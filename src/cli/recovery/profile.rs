use super::Result;
use serde::Deserialize;
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};
use usbteroid::scoped::{Hooks, Stage};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Profile {
    pub(super) expected_mbps: Option<String>,
    pre_recovery: Option<Vec<String>>,
    post_recovery: Option<Vec<String>>,
    health_check: Option<Vec<String>>,
    on_success: Option<Vec<String>>,
    on_degraded: Option<Vec<String>>,
    on_failure: Option<Vec<String>>,
}

impl Profile {
    fn argv(&self, stage: Stage) -> Option<&[String]> {
        match stage {
            Stage::PreRecovery => &self.pre_recovery,
            Stage::PostRecovery => &self.post_recovery,
            Stage::HealthCheck => &self.health_check,
            Stage::OnSuccess => &self.on_success,
            Stage::OnDegraded => &self.on_degraded,
            Stage::OnFailure => &self.on_failure,
        }
        .as_deref()
    }

    pub(super) fn read(path: Option<&PathBuf>) -> Result<Self> {
        use std::io::Read;
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let mut input = Vec::new();
        std::fs::File::open(path)?
            .take(65537)
            .read_to_end(&mut input)?;
        if input.len() > 65536 {
            return Err("recovery profile exceeds 64 KiB".into());
        }
        let profile: Self = serde_json::from_slice(&input)?;
        if profile.pre_recovery.is_some() != profile.post_recovery.is_some() {
            return Err("pre_recovery and post_recovery must be configured together".into());
        }
        for stage in [
            Stage::PreRecovery,
            Stage::PostRecovery,
            Stage::HealthCheck,
            Stage::OnSuccess,
            Stage::OnDegraded,
            Stage::OnFailure,
        ] {
            if let Some(argv) = profile.argv(stage)
                && argv
                    .first()
                    .is_none_or(|path| !std::path::Path::new(path).is_absolute())
            {
                return Err("hook commands require an absolute executable path".into());
            }
        }
        Ok(profile)
    }
}

impl Hooks for Profile {
    fn run(&mut self, stage: Stage) -> Option<bool> {
        self.argv(stage).map(run_hook)
    }
}

#[cfg(target_os = "linux")]
fn run_hook(argv: &[String]) -> bool {
    use std::{
        os::unix::process::CommandExt,
        process::{Command, Stdio},
    };
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(feature = "linux-native")]
    // The child starts with the caller's blocked signals. Restore their normal mask before exec.
    unsafe {
        command.pre_exec(|| {
            let mut mask = std::mem::MaybeUninit::uninit();
            if libc::sigemptyset(mask.as_mut_ptr()) != 0
                || libc::sigprocmask(libc::SIG_SETMASK, mask.as_ptr(), std::ptr::null_mut()) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if start.elapsed() < Duration::from_secs(15) => {
                std::thread::sleep(Duration::from_millis(50))
            }
            _ => {
                #[cfg(feature = "linux-native")]
                if let Ok(pid) = i32::try_from(child.id()) {
                    // The child is still owned here and leads its own process group.
                    unsafe {
                        libc::kill(-pid, libc::SIGKILL);
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn run_hook(_: &[String]) -> bool {
    false
}
