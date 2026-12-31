//! AF-Desktop 任务栏与桌面表面轻量宿主库入口。

#[cfg(windows)]
mod native;
mod presentation;

#[derive(Clone, Debug)]
pub struct HostLaunchOptions {
    pub embedded_runtime: bool,
    pub acquire_mutex: bool,
    pub init_diagnostics: bool,
    pub external_stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl HostLaunchOptions {
    pub fn standalone() -> Self {
        Self {
            embedded_runtime: false,
            acquire_mutex: true,
            init_diagnostics: true,
            external_stop: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostExit {
    Normal,
    Restart,
}

pub fn run_from_args(args: &[String], options: HostLaunchOptions) -> Result<HostExit, String> {
    let log = options
        .init_diagnostics
        .then(|| af_diagnostics::init(af_diagnostics::Process::Host))
        .flatten();
    #[cfg(windows)]
    let result = native::run_with_options(args, options);
    #[cfg(not(windows))]
    let result: Result<HostExit, String> = {
        let _ = (args, options);
        Err("Windows desktop required".into())
    };
    if result.is_err()
        && let Some(log) = log
    {
        log.record("AF-HOST-001", "failed");
    }
    result
}
