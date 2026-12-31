//! 执行歌词来源计划。提供器的 future 必须可通过丢弃停止，阻塞文件搜索占用独立工作槽。

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use af_lyrics::ParseOptions;
use af_lyrics::arbitration::{
    self, LocalEvidence, LocalMode, OnlinePlan, OnlineResult, OnlineRule, Outcome, Selection,
    Source, SourceSettings,
};
use af_lyrics::local::{Confidence, LocalMatch};
use af_lyrics::retrieval::{Resolution, Ticket};
use tokio::sync::{Semaphore, oneshot};
use tokio::time::{Instant as AsyncInstant, timeout, timeout_at};

use super::apple_music::{self, AppleMusicOriginal, AppleMusicResolver, Picked};

const LOCAL_TIMEOUT: Duration = Duration::from_secs(6);
const PER_SOURCE: Duration = Duration::from_secs(6);
const DEFAULT_TOTAL: Duration = Duration::from_secs(12);
const MANUAL_PER_SOURCE: Duration = Duration::from_secs(5);
const ORIGINAL_NAME_BUDGET: Duration = Duration::from_secs(2);
const WORD_UPGRADE_BUDGET: Duration = Duration::from_millis(1_800);
const FALLBACK_RACE_AFTER_HIT: Duration = Duration::from_millis(1_500);

#[derive(Clone)]
pub(super) struct ProvisionalSink {
    tx: tokio::sync::mpsc::Sender<Resolution>,
    wake: Arc<tokio::sync::Notify>,
}

impl ProvisionalSink {
    pub(super) fn new(
        tx: tokio::sync::mpsc::Sender<Resolution>,
        wake: Arc<tokio::sync::Notify>,
    ) -> Self {
        Self { tx, wake }
    }

    pub(super) fn emit(&self, ticket: &Ticket, resolution: Resolution) {
        if !ticket.is_cancelled() {
            let _ = self.tx.try_send(resolution);
            self.wake.notify_one();
        }
    }
}

#[derive(Clone)]
pub(super) struct Request {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: Option<u64>,
    pub playback_source: String,
    pub netease_track_id: Option<String>,
    pub deadline: Option<AsyncInstant>,
    pub ticket: Option<Ticket>,
}

impl Request {
    pub fn parse_options(&self) -> ParseOptions<'_> {
        ParseOptions {
            title: Some(&self.title),
            artist: Some(&self.artist),
            duration_ms: self.duration_ms,
            ..ParseOptions::default()
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.ticket.as_ref().is_some_and(Ticket::is_cancelled)
    }

    fn with_original(&self, original: &AppleMusicOriginal) -> Self {
        Self {
            title: original.title.clone(),
            artist: original.artist.clone(),
            album: original.album.clone(),
            duration_ms: apple_music::second_round_duration_ms(
                self.duration_ms,
                original.duration_seconds,
            ),
            ..self.clone()
        }
    }
}

pub(super) struct ProviderMatch {
    pub score: u8,
    pub resolution: Resolution,
}

pub(super) type Fetch<'a> = Pin<Box<dyn Future<Output = Option<ProviderMatch>> + Send + 'a>>;
type Completed = (OnlineResult, Resolution);

pub(super) trait Provider: Send + Sync {
    fn source(&self) -> Source;
    fn fetch<'a>(&'a self, request: &'a Request) -> Fetch<'a>;
}

struct SecondRound {
    request: Request,
    online: Option<Completed>,
}

pub(super) struct Coordinator {
    roots: Arc<[PathBuf]>,
    local_slot: Arc<Semaphore>,
    local_mode: LocalMode,
    providers: Arc<[Box<dyn Provider>]>,
    plan: OnlinePlan,
    apple_music: Option<Arc<AppleMusicResolver>>,
    apple_music_original_name: bool,
    original_name_budget: Duration,
}

impl Coordinator {
    pub fn new(
        roots: Vec<PathBuf>,
        settings: SourceSettings,
        providers: Vec<Box<dyn Provider>>,
        apple_music: Option<Arc<AppleMusicResolver>>,
        apple_music_original_name: bool,
        prefer_word_by_word: bool,
    ) -> Self {
        Self::with_configuration(
            roots,
            settings,
            providers.into(),
            Arc::new(Semaphore::new(1)),
            apple_music,
            apple_music_original_name,
            prefer_word_by_word,
            ORIGINAL_NAME_BUDGET,
        )
    }

    pub fn configured(
        &self,
        roots: Vec<PathBuf>,
        settings: SourceSettings,
        apple_music_original_name: bool,
        prefer_word_by_word: bool,
    ) -> Self {
        Self::with_configuration(
            roots,
            settings,
            Arc::clone(&self.providers),
            Arc::clone(&self.local_slot),
            self.apple_music.clone(),
            apple_music_original_name,
            prefer_word_by_word,
            self.original_name_budget,
        )
    }

    #[cfg(test)]
    pub fn with_original_name_budget(mut self, budget: Duration) -> Self {
        self.original_name_budget = budget;
        self
    }

    #[allow(clippy::too_many_arguments)]
    fn with_configuration(
        roots: Vec<PathBuf>,
        settings: SourceSettings,
        providers: Arc<[Box<dyn Provider>]>,
        local_slot: Arc<Semaphore>,
        apple_music: Option<Arc<AppleMusicResolver>>,
        apple_music_original_name: bool,
        prefer_word_by_word: bool,
        original_name_budget: Duration,
    ) -> Self {
        let sources: Vec<_> = providers.iter().map(|provider| provider.source()).collect();
        let mut plan = settings.online_plan(&sources);
        plan.prefer_word_by_word = prefer_word_by_word;
        let local_mode = if roots.is_empty() {
            LocalMode::Disabled
        } else {
            settings.local_mode
        };
        Self {
            roots: roots.into(),
            local_slot,
            local_mode,
            providers,
            plan,
            apple_music,
            apple_music_original_name,
            original_name_budget,
        }
    }

    pub fn enabled(&self) -> bool {
        self.local_mode != LocalMode::Disabled || self.has_online()
    }

    pub fn local_only_busy(&self) -> bool {
        !self.has_online() && self.local_slot.available_permits() == 0
    }

    fn has_online(&self) -> bool {
        self.plan.preferred.is_some() || !self.plan.sources.is_empty()
    }

    fn uses_original_names(&self, request: &Request) -> bool {
        self.apple_music_original_name
            && self.apple_music.is_some()
            && self.has_online()
            && !request.artist.trim().is_empty()
            && apple_music::is_apple_music(&request.playback_source)
    }

    #[cfg(test)]
    pub async fn fetch(&self, request: Request, ticket: Ticket) -> Option<Resolution> {
        self.fetch_progressive(request, ticket, None).await
    }

    pub async fn fetch_progressive(
        &self,
        mut request: Request,
        ticket: Ticket,
        sink: Option<ProvisionalSink>,
    ) -> Option<Resolution> {
        request.ticket = Some(ticket.clone());
        if self.uses_original_names(&request) {
            return if self.plan.rule == OnlineRule::Default {
                self.fetch_apple_default(&request, &ticket, sink.as_ref())
                    .await
            } else {
                self.fetch_apple_manual(&request, &ticket).await
            };
        }
        let mut local = None;
        if self.local_mode == LocalMode::First {
            local = self.local(&request, &ticket).await;
            if ticket.is_cancelled() {
                return None;
            }
            if is_corroborated(local.as_ref()) {
                return Resolution::from_document(local?.document);
            }
        }
        if ticket.is_cancelled() {
            return None;
        }
        let online = self.online(&request, sink.as_ref()).await;
        let online_summary = online.as_ref().map(|(result, _)| *result);
        if self.local_mode == LocalMode::FallbackOnly
            && online_summary.is_none_or(|result| !result.outcome.available())
            && !ticket.is_cancelled()
        {
            local = self.local(&request, &ticket).await;
        }
        if ticket.is_cancelled() {
            return None;
        }
        let evidence = local.as_ref().map(LocalEvidence::from);
        match arbitration::choose_result(self.local_mode, evidence, online_summary) {
            Selection::Local => Resolution::from_document(local?.document),
            Selection::Online { .. } => online.map(|(_, resolution)| resolution),
            Selection::TemporaryFailure => None,
        }
    }

    async fn fetch_apple_default(
        &self,
        request: &Request,
        ticket: &Ticket,
        sink: Option<&ProvisionalSink>,
    ) -> Option<Resolution> {
        let mut local_first = None;
        if self.local_mode == LocalMode::First {
            local_first = self.local(request, ticket).await;
            if ticket.is_cancelled() {
                return None;
            }
            if is_corroborated(local_first.as_ref()) {
                return Resolution::from_document(local_first?.document);
            }
        }
        if ticket.is_cancelled() {
            return None;
        }

        let first_deadline = AsyncInstant::now() + DEFAULT_TOTAL;
        let stage_deadline = first_deadline + self.original_name_budget;
        let mut preferred_result = None;
        let mut preferred_accepted_no_lyrics = false;
        let mut word_upgrade_only = false;
        let mut round1_emitted: Option<OnlineResult> = None;
        if let Some(source) = self.plan.preferred {
            preferred_result = self.attempt(source, request, PER_SOURCE).await;
            if ticket.is_cancelled() {
                return None;
            }
            if let Some(result) = &preferred_result {
                if self.plan.accepts_preferred(result.0) {
                    if apple_music::is_reliable(result.0, self.plan.prefer_word_by_word) {
                        return Some(result.1.clone());
                    }
                    // 优先源高分确认无歌词时结束首轮并发，只继续并行第二轮原名解析。
                    preferred_accepted_no_lyrics = true;
                } else if self.plan.fast_publishable_preferred(result.0)
                    && self.plan.prefer_word_by_word
                {
                    word_upgrade_only = true;
                    emit_provisional(sink, request, result.1.clone());
                    round1_emitted = Some(result.0);
                }
            }
        }

        let (local_tx, mut local_rx) = oneshot::channel::<Option<LocalMatch>>();
        let check_second_local = self.local_mode == LocalMode::First;
        let second_local_tx = if check_second_local {
            Some(local_tx)
        } else {
            let _ = local_tx.send(None);
            None
        };

        let first_fut = async {
            if preferred_accepted_no_lyrics {
                preferred_result
            } else {
                self.default_fallback_online(
                    request,
                    preferred_result,
                    first_deadline,
                    word_upgrade_only,
                    sink,
                )
                .await
            }
        };
        let second_fut = self.apple_second_round(request, stage_deadline, second_local_tx, ticket);

        tokio::pin!(first_fut);
        tokio::pin!(second_fut);
        let mut first_done: Option<Option<Completed>> = None;
        let mut second_done: Option<Option<SecondRound>> = None;
        let mut second_local_done: Option<Option<LocalMatch>> =
            (!check_second_local).then_some(None);
        loop {
            if ticket.is_cancelled() {
                return None;
            }
            if second_local_done
                .as_ref()
                .and_then(|local| local.as_ref())
                .is_some_and(|local| is_corroborated(Some(local)))
            {
                let local = second_local_done.unwrap().unwrap();
                return Resolution::from_document(local.document);
            }
            if let Some(first_res) = &first_done {
                if first_res.as_ref().is_some_and(|(result, _)| {
                    apple_music::is_reliable(*result, self.plan.prefer_word_by_word)
                }) && second_local_done.is_some()
                {
                    return first_res.as_ref().map(|(_, resolution)| resolution.clone());
                }
                if second_done.is_some() {
                    let first_res = first_done.take().unwrap();
                    let second_res = second_done.take().unwrap();
                    let second_local = second_local_done.take().flatten();
                    return self
                        .finish_apple_default(
                            request,
                            first_res,
                            local_first,
                            second_res.as_ref(),
                            second_local,
                            ticket,
                        )
                        .await;
                }
            }
            tokio::select! {
                biased;
                found = &mut local_rx, if second_local_done.is_none() => {
                    second_local_done = Some(found.ok().flatten());
                }
                res = &mut first_fut, if first_done.is_none() => {
                    if let Some((result, resolution)) = &res
                        && result.outcome.available()
                        && should_emit_upgrade(round1_emitted, *result)
                    {
                        emit_provisional(sink, request, resolution.clone());
                        round1_emitted = Some(*result);
                    }
                    first_done = Some(res);
                }
                res = &mut second_fut, if second_done.is_none() => {
                    if second_local_done.is_none() {
                        second_local_done = Some(local_rx.try_recv().ok().flatten());
                    }
                    second_done = Some(res);
                }
            }
        }
    }

    async fn finish_apple_default(
        &self,
        request: &Request,
        first_online: Option<Completed>,
        first_local: Option<LocalMatch>,
        second_round: Option<&SecondRound>,
        second_local: Option<LocalMatch>,
        ticket: &Ticket,
    ) -> Option<Resolution> {
        let (second_online, restored_req) = match second_round {
            Some(round) => (round.online.clone(), Some(&round.request)),
            None => (None, None),
        };
        let picked = apple_music::pick(
            first_online,
            first_local,
            second_online,
            second_local,
            self.plan.prefer_word_by_word,
        );
        if self.local_mode == LocalMode::FallbackOnly
            && !matches!(&picked, Some(Picked::Online(result, _)) if result.outcome.available())
            && !ticket.is_cancelled()
            && let Some(local) = self
                .match_conservative_local(request, restored_req, ticket)
                .await
        {
            return Resolution::from_document(local.document);
        }
        if ticket.is_cancelled() {
            return None;
        }
        match picked? {
            Picked::Local(document) => Resolution::from_document(document),
            Picked::Online(_, resolution) => Some(resolution),
        }
    }

    async fn apple_second_round(
        &self,
        request: &Request,
        stage_deadline: AsyncInstant,
        local_tx: Option<oneshot::Sender<Option<LocalMatch>>>,
        ticket: &Ticket,
    ) -> Option<SecondRound> {
        let resolve_budget = clamp_until(stage_deadline, self.original_name_budget);
        let Some(original) = self.resolve_original(request, resolve_budget, ticket).await else {
            if let Some(tx) = local_tx {
                let _ = tx.send(None);
            }
            return None;
        };
        if ticket.is_cancelled() {
            return None;
        }
        let restored = request.with_original(&original);
        let round_budget = clamp_until(stage_deadline, PER_SOURCE);
        if round_budget.is_zero() {
            if let Some(tx) = local_tx {
                let _ = tx.send(None);
            }
            return Some(SecondRound {
                request: restored,
                online: None,
            });
        }
        let local_fut = async {
            if let Some(tx) = local_tx {
                let found = timeout_at(stage_deadline, self.local(&restored, ticket))
                    .await
                    .ok()
                    .flatten();
                let _ = tx.send(found);
            }
        };
        let online_fut = self.online_second_round(&restored, stage_deadline);
        let (online, ()) = tokio::join!(online_fut, local_fut);
        Some(SecondRound {
            request: restored,
            online,
        })
    }

    async fn fetch_apple_manual(&self, request: &Request, ticket: &Ticket) -> Option<Resolution> {
        let mut local_first = None;
        if self.local_mode == LocalMode::First {
            local_first = self.local(request, ticket).await;
            if ticket.is_cancelled() {
                return None;
            }
            if is_corroborated(local_first.as_ref()) {
                return Resolution::from_document(local_first?.document);
            }
        }
        let restored = self
            .resolve_original(request, self.original_name_budget, ticket)
            .await
            .map(|original| request.with_original(&original));
        if ticket.is_cancelled() {
            return None;
        }
        let mut local_restored = None;
        if self.local_mode == LocalMode::First
            && let Some(restored_req) = &restored
        {
            local_restored = self.local(restored_req, ticket).await;
            if ticket.is_cancelled() {
                return None;
            }
            if is_corroborated(local_restored.as_ref()) {
                return Resolution::from_document(local_restored?.document);
            }
        }
        let active_request = restored.as_ref().unwrap_or(request);
        let online = self.online(active_request, None).await;
        if ticket.is_cancelled() {
            return None;
        }
        let online_summary = online.as_ref().map(|(result, _)| *result);
        let local = if self.local_mode == LocalMode::FallbackOnly
            && online_summary.is_none_or(|result| !result.outcome.available())
        {
            self.match_conservative_local(request, restored.as_ref(), ticket)
                .await
        } else {
            pick_manual_local(local_first, local_restored)
        };
        if ticket.is_cancelled() {
            return None;
        }
        let evidence = local.as_ref().map(LocalEvidence::from);
        match arbitration::choose_result(self.local_mode, evidence, online_summary) {
            Selection::Local => Resolution::from_document(local?.document),
            Selection::Online { .. } => online.map(|(_, resolution)| resolution),
            Selection::TemporaryFailure => None,
        }
    }

    async fn resolve_original(
        &self,
        request: &Request,
        budget: Duration,
        ticket: &Ticket,
    ) -> Option<AppleMusicOriginal> {
        if budget.is_zero() || ticket.is_cancelled() {
            return None;
        }
        let resolver = self.apple_music.as_ref()?;
        timeout(budget, resolver.resolve(request, ticket))
            .await
            .ok()?
    }

    async fn match_conservative_local(
        &self,
        request: &Request,
        restored: Option<&Request>,
        ticket: &Ticket,
    ) -> Option<LocalMatch> {
        let current = self.local(request, ticket).await;
        if ticket.is_cancelled() {
            return None;
        }
        let restored_match = match restored {
            Some(restored_req) => self.local(restored_req, ticket).await,
            None => None,
        };
        if ticket.is_cancelled() {
            return None;
        }
        if is_corroborated(current.as_ref()) {
            current
        } else if is_corroborated(restored_match.as_ref()) {
            restored_match
        } else {
            current.or(restored_match)
        }
    }

    async fn local(&self, request: &Request, ticket: &Ticket) -> Option<LocalMatch> {
        let permit = Arc::clone(&self.local_slot).try_acquire_owned().ok()?;
        let roots = Arc::clone(&self.roots);
        let ticket = ticket.clone();
        let title = request.title.clone();
        let artist = request.artist.clone();
        let duration_ms = request.duration_ms;
        let started = Instant::now();
        let job = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let cancelled = || ticket.is_cancelled() || started.elapsed() >= LOCAL_TIMEOUT;
            let result = af_lyrics::local::search(
                &roots,
                ParseOptions {
                    title: Some(&title),
                    artist: Some(&artist),
                    duration_ms,
                    ..ParseOptions::default()
                },
                cancelled,
            )
            .ok()
            .flatten();
            if cancelled() { None } else { result }
        });
        timeout(LOCAL_TIMEOUT, job).await.ok()?.ok()?
    }

    async fn default_fallback_online(
        &self,
        request: &Request,
        preferred_result: Option<Completed>,
        deadline: AsyncInstant,
        word_upgrade_only: bool,
        sink: Option<&ProvisionalSink>,
    ) -> Option<Completed> {
        let mut completed = Vec::new();
        if let Some(result) = preferred_result {
            completed.push(result);
        }
        let sources: Vec<Source> = if word_upgrade_only {
            self.plan
                .sources
                .iter()
                .copied()
                .filter(|source| source.supports_word_timing())
                .collect()
        } else {
            self.plan.sources.clone()
        };
        if sources.is_empty() {
            return completed.into_iter().next();
        }
        let remaining = deadline.saturating_duration_since(AsyncInstant::now());
        let cap = if word_upgrade_only {
            WORD_UPGRADE_BUDGET
        } else {
            PER_SOURCE
        };
        // 优先源耗尽总预算时仍给备用阶段一次有界机会。
        let budget = if remaining.is_zero() {
            cap
        } else {
            cap.min(remaining)
        };
        let mut running =
            RaceFutures::new(sources.iter().map(|&source| async move {
                (source, self.attempt(source, request, budget).await)
            }));
        let mut pending = sources;
        let mut published = word_upgrade_only
            .then(|| completed.first().map(|(result, _)| *result))
            .flatten();
        let mut race_deadline: Option<AsyncInstant> = None;
        loop {
            tokio::select! {
                next = running.next() => {
                    let Some((source, maybe_completed)) = next else {
                        break;
                    };
                    if let Some(pos) = pending.iter().position(|item| *item == source) {
                        pending.swap_remove(pos);
                    }
                    if request.is_cancelled() {
                        return None;
                    }
                    if let Some(item) = maybe_completed {
                        let item_summary = item.0;
                        completed.push(item);
                        let summaries: Vec<_> =
                            completed.iter().map(|(result, _)| *result).collect();
                        if let Some(unbeatable) = self.plan.is_unbeatable_online(
                            &summaries,
                            &pending,
                            &request.playback_source,
                        ) {
                            return completed
                                .into_iter()
                                .find(|(result, _)| *result == unbeatable);
                        }
                        if let Some(best) = arbitration::choose_online(
                            &self.plan,
                            &summaries,
                            &request.playback_source,
                        )
                            && best.outcome.available()
                            && Some(best) != published
                            && should_emit_upgrade(published, best)
                        {
                            if let Some((_, res)) = completed.iter().find(|(r, _)| *r == best) {
                                emit_provisional(sink, request, res.clone());
                            }
                            published = Some(best);
                        }
                        if !word_upgrade_only
                            && race_deadline.is_none()
                            && item_summary.outcome.available()
                            && outcome_score(item_summary.outcome)
                                >= arbitration::PREFERRED_MINIMUM_SCORE
                        {
                            race_deadline = Some(AsyncInstant::now() + FALLBACK_RACE_AFTER_HIT);
                        }
                    }
                }
                _ = async {
                    match race_deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                }, if race_deadline.is_some() => {
                    break;
                }
            }
        }
        let summaries: Vec<_> = completed.iter().map(|(result, _)| *result).collect();
        let selected =
            arbitration::choose_online(&self.plan, &summaries, &request.playback_source)?;
        completed
            .into_iter()
            .find(|(result, _)| *result == selected)
    }

    async fn online_second_round(
        &self,
        restored: &Request,
        stage_deadline: AsyncInstant,
    ) -> Option<Completed> {
        let budget = clamp_until(stage_deadline, PER_SOURCE);
        if budget.is_zero() {
            return None;
        }
        let mut running = RaceFutures::new(
            self.plan
                .preferred
                .into_iter()
                .chain(self.plan.sources.iter().copied())
                .map(|source| self.attempt(source, restored, budget)),
        );
        let mut completed = Vec::new();
        while let Some(result) = running.next().await {
            if let Some(result) = result {
                if self.plan.preferred == Some(result.0.source)
                    && apple_music::is_reliable(result.0, self.plan.prefer_word_by_word)
                {
                    return Some(result);
                }
                completed.push(result);
            }
        }
        let summaries: Vec<_> = completed.iter().map(|(result, _)| *result).collect();
        let selected =
            arbitration::choose_online(&self.plan, &summaries, &restored.playback_source)?;
        completed
            .into_iter()
            .find(|(result, _)| *result == selected)
    }

    async fn online(&self, request: &Request, sink: Option<&ProvisionalSink>) -> Option<Completed> {
        let completed = match self.plan.rule {
            OnlineRule::Default => {
                let deadline = AsyncInstant::now() + DEFAULT_TOTAL;
                let mut preferred_result = None;
                let mut word_upgrade_only = false;
                if let Some(source) = self.plan.preferred
                    && let Some(result) = self.attempt(source, request, PER_SOURCE).await
                {
                    if self.plan.accepts_preferred(result.0) {
                        return Some(result);
                    }
                    word_upgrade_only = self.plan.fast_publishable_preferred(result.0)
                        && self.plan.prefer_word_by_word;
                    if word_upgrade_only {
                        emit_provisional(sink, request, result.1.clone());
                    }
                    preferred_result = Some(result);
                }
                return self
                    .default_fallback_online(
                        request,
                        preferred_result,
                        deadline,
                        word_upgrade_only,
                        sink,
                    )
                    .await;
            }
            OnlineRule::Sequential => {
                let mut completed = Vec::new();
                for &source in &self.plan.sources {
                    if let Some(result) = self.attempt(source, request, MANUAL_PER_SOURCE).await {
                        let available = result.0.outcome.available();
                        completed.push(result);
                        if available {
                            break;
                        }
                    }
                }
                completed
            }
            OnlineRule::ParallelOrdered => {
                let futures = self
                    .plan
                    .sources
                    .iter()
                    .map(|&source| self.attempt(source, request, MANUAL_PER_SOURCE))
                    .collect();
                collect_ordered(futures).await
            }
            OnlineRule::ParallelFirstAvailable => {
                let mut running = RaceFutures::new(
                    self.plan
                        .sources
                        .iter()
                        .map(|&source| self.attempt(source, request, MANUAL_PER_SOURCE)),
                );
                let mut completed = Vec::new();
                while let Some(result) = running.next().await {
                    if let Some(result) = result {
                        let available = result.0.outcome.available();
                        completed.push(result);
                        if available {
                            break;
                        }
                    }
                }
                completed
            }
        };
        let summaries: Vec<_> = completed.iter().map(|(result, _)| *result).collect();
        let selected =
            arbitration::choose_online(&self.plan, &summaries, &request.playback_source)?;
        completed
            .into_iter()
            .find(|(result, _)| *result == selected)
    }

    async fn attempt(
        &self,
        source: Source,
        request: &Request,
        budget: Duration,
    ) -> Option<Completed> {
        if request.is_cancelled() {
            return None;
        }
        let provider = self
            .providers
            .iter()
            .find(|provider| provider.source() == source)?;
        let mut scoped = request.clone();
        scoped.deadline = Some(AsyncInstant::now() + budget);
        let result = timeout(budget, provider.fetch(&scoped)).await.ok()??;
        let outcome = match &result.resolution {
            Resolution::Available(document) => Outcome::Available {
                score: result.score,
                has_word_timing: document.has_word_timing(),
            },
            Resolution::ConfirmedNoLyrics => Outcome::ConfirmedNoLyrics {
                score: result.score,
            },
        };
        Some((OnlineResult { source, outcome }, result.resolution))
    }
}

fn outcome_score(outcome: Outcome) -> u8 {
    match outcome {
        Outcome::Available { score, .. } | Outcome::ConfirmedNoLyrics { score } => score,
    }
}

fn should_emit_upgrade(published: Option<OnlineResult>, best: OnlineResult) -> bool {
    match published {
        None => true,
        Some(prev) => {
            (best.outcome.has_word_timing() && !prev.outcome.has_word_timing())
                || (best.outcome.has_word_timing() == prev.outcome.has_word_timing()
                    && outcome_score(best.outcome) > outcome_score(prev.outcome))
        }
    }
}

fn emit_provisional(sink: Option<&ProvisionalSink>, request: &Request, resolution: Resolution) {
    if let (Some(sink), Some(ticket)) = (sink, request.ticket.as_ref()) {
        sink.emit(ticket, resolution);
    }
}

fn clamp_until(deadline: AsyncInstant, cap: Duration) -> Duration {
    deadline
        .saturating_duration_since(AsyncInstant::now())
        .min(cap)
}

fn is_corroborated(local: Option<&LocalMatch>) -> bool {
    local.is_some_and(|found| found.confidence == Confidence::Corroborated)
}

fn pick_manual_local(
    local_first: Option<LocalMatch>,
    local_restored: Option<LocalMatch>,
) -> Option<LocalMatch> {
    if local_restored
        .as_ref()
        .is_some_and(|found| found.confidence == Confidence::TitleOnly)
    {
        return local_restored;
    }
    if local_first
        .as_ref()
        .is_some_and(|found| found.confidence == Confidence::TitleOnly)
    {
        return local_first;
    }
    local_restored.or(local_first)
}

struct RaceFutures<F> {
    futures: Vec<Pin<Box<F>>>,
    cursor: usize,
}

impl<F: Future> RaceFutures<F> {
    fn new(futures: impl IntoIterator<Item = F>) -> Self {
        Self {
            futures: futures.into_iter().map(Box::pin).collect(),
            cursor: 0,
        }
    }

    async fn next(&mut self) -> Option<F::Output> {
        std::future::poll_fn(|cx| {
            let len = self.futures.len();
            if len == 0 {
                return std::task::Poll::Ready(None);
            }
            let start = self.cursor % len;
            for offset in 0..len {
                let idx = (start + offset) % len;
                if let std::task::Poll::Ready(value) = self.futures[idx].as_mut().poll(cx) {
                    self.futures.swap_remove(idx);
                    self.cursor = if self.futures.is_empty() {
                        0
                    } else {
                        idx % self.futures.len()
                    };
                    return std::task::Poll::Ready(Some(value));
                }
            }
            std::task::Poll::Pending
        })
        .await
    }
}

async fn collect_ordered<F>(futures: Vec<F>) -> Vec<Completed>
where
    F: Future<Output = Option<Completed>>,
{
    let mut slots: Vec<Option<Pin<Box<F>>>> =
        futures.into_iter().map(|f| Some(Box::pin(f))).collect();
    let mut outputs: Vec<Option<Option<Completed>>> = (0..slots.len()).map(|_| None).collect();
    let mut next_idx = 0usize;
    let mut completed = Vec::new();
    std::future::poll_fn(|cx| {
        for (slot, output) in slots.iter_mut().zip(outputs.iter_mut()) {
            if let Some(fut) = slot.as_mut()
                && let std::task::Poll::Ready(value) = fut.as_mut().poll(cx)
            {
                *output = Some(value);
                *slot = None;
            }
        }
        while next_idx < outputs.len() {
            let Some(result) = outputs[next_idx].take() else {
                return std::task::Poll::Pending;
            };
            next_idx += 1;
            if let Some(result) = result {
                let available = result.0.outcome.available();
                completed.push(result);
                if available {
                    return std::task::Poll::Ready(());
                }
            }
        }
        std::task::Poll::Ready(())
    })
    .await;
    completed
}

#[cfg(test)]
mod tests;
