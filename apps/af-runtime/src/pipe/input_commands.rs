//! 只对仍命中当前宿主代际的输入意图调用现有媒体和音频用例。

use af_audio::volume::{Application, Change};
use af_contract::{
    Failure,
    audio::ReadState,
    input::{ClickAction, Intent},
    media::{MediaAction, MediaSession, MediaTarget},
};

use super::Services;
use crate::{
    input::{live::Routed, raw::Packet},
    media::source::{SourceWindow, matches_source},
};

const VOLUME_STEP_PERCENT: i32 = 2;

pub(super) async fn handle(packet: Option<Packet>, instance_id: &str, services: &mut Services) {
    let Some(packet) = packet else {
        services.input.stop().await;
        return;
    };
    if let Packet::Hotkey { binding, tick } = packet {
        if let Some(generation) = services.input.hotkey_generation() {
            let _ = services
                .device_switches
                .hotkey(binding.direction, generation, tick, &mut services.audio)
                .await;
        }
        return;
    }
    for routed in services.input.route(packet, &services.taskbar) {
        let _ = apply(&routed, instance_id, services).await;
        services.input.complete(routed.intent);
    }
}

async fn apply(routed: &Routed, instance_id: &str, services: &mut Services) -> Result<(), Failure> {
    if let Intent::CycleDevice { direction, steps } = routed.intent {
        services
            .device_switches
            .preview(
                direction,
                steps,
                routed,
                &mut services.audio,
                &services.taskbar,
            )
            .await?;
        return Ok(());
    }
    if !matches!(
        routed.intent,
        Intent::Skip { .. }
            | Intent::CycleSource { .. }
            | Intent::AdjustVolume { .. }
            | Intent::Activate {
                action: ClickAction::TogglePlayback | ClickAction::ActivateSource
            }
    ) || !routed.current(&services.taskbar)
    {
        return Ok(());
    }
    let smtc = services.media.ensure_smtc().await?;
    let snapshot = smtc
        .snapshot()
        .await
        .map_err(|error| Failure::Unavailable(error.to_string().into()))?;
    if !routed.current(&services.taskbar) {
        return Ok(());
    }
    let target = |session: &MediaSession| MediaTarget {
        instance_id: instance_id.into(),
        key: session.key.clone(),
        generation: session.generation,
    };
    match routed.intent {
        Intent::Skip { previous, .. } => {
            if let Some(selected) = snapshot.selected() {
                let operation = if previous {
                    MediaAction::Previous
                } else {
                    MediaAction::Next
                };
                smtc.control(&target(selected), operation, None).await?;
            }
        }
        Intent::Activate {
            action: ClickAction::TogglePlayback,
        } => {
            if let Some(selected) = snapshot.selected() {
                smtc.control(&target(selected), MediaAction::Toggle, None)
                    .await?;
            }
        }
        Intent::Activate {
            action: ClickAction::ActivateSource,
        } => {
            let Some(selected) = snapshot.selected() else {
                return Ok(());
            };
            let source = selected.source_id.clone();
            if let Ok(Some(window)) =
                tokio::task::spawn_blocking(move || SourceWindow::find(&source)).await
                && routed.current(&services.taskbar)
            {
                window.activate();
            }
        }
        Intent::CycleSource { steps } => {
            if snapshot.sessions.is_empty() {
                return Ok(());
            }
            let current = snapshot
                .selection
                .key
                .as_deref()
                .and_then(|key| {
                    snapshot
                        .sessions
                        .iter()
                        .position(|session| session.key == key)
                })
                .unwrap_or(0);
            let next =
                (current as i64 + i64::from(steps)).rem_euclid(snapshot.sessions.len() as i64);
            let selection = smtc.select(&target(&snapshot.sessions[next as usize]))?;
            services.lyrics.select_session(selection.key.as_deref());
        }
        Intent::AdjustVolume { steps } => {
            let Some(selected) = snapshot.selected() else {
                return Ok(());
            };
            let sessions = services.audio.sessions().await?;
            if sessions.state != ReadState::Complete || !routed.current(&services.taskbar) {
                return Ok(());
            }
            let mut matches = sessions
                .items
                .into_iter()
                .filter(|entry| match &entry.application {
                    Application::Package { id } => {
                        matches_source(&selected.source_id, Some(id), None)
                    }
                    Application::Executable { path } => {
                        matches_source(&selected.source_id, None, Some(path))
                    }
                    _ => false,
                });
            if let Some(entry) = matches.next()
                && matches.next().is_none()
            {
                let percent = i32::from(entry.volume_percent)
                    .saturating_add(steps.saturating_mul(VOLUME_STEP_PERCENT))
                    .clamp(0, 100);
                services
                    .audio
                    .apply_application(entry.id, Change::Volume { percent })
                    .await?;
            }
        }
        _ => {}
    }
    Ok(())
}
