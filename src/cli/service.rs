use clap::Subcommand;

#[derive(Subcommand)]
pub(super) enum Command {
    Install,
    Uninstall,
    Status,
}

pub(super) fn run(command: &Command, dry_run: bool, json: bool) -> super::Result {
    if !cfg!(target_os = "linux") {
        return Err("systemd service requires Linux".into());
    }
    let target = std::path::Path::new("/etc/systemd/system/usbteroid.service");
    if matches!(command, Command::Status) || dry_run {
        return if json {
            super::emit(
                "service",
                serde_json::json!({"installed": target.is_file(), "dry_run": dry_run}),
            )
        } else {
            println!("USBteroid unit installed: {}", target.is_file());
            Ok(())
        };
    }
    use std::{fs, io::Write, process};
    let unit = include_bytes!("../../packaging/systemd/usbteroid.service");
    match command {
        Command::Install => {
            if !std::path::Path::new("/usr/bin/usbteroid").is_file() {
                return Err(
                    "install binary at /usr/bin/usbteroid before registering the service".into(),
                );
            }
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(target)?;
            if let Err(error) = file.write_all(unit).and_then(|()| file.sync_all()) {
                let _ = fs::remove_file(target);
                return Err(error.into());
            }
        }
        Command::Uninstall => {
            if fs::read(target)? != unit {
                return Err("unit differs from the USBteroid service template".into());
            }
            if !process::Command::new("systemctl")
                .args(["disable", "--now", "usbteroid.service"])
                .status()?
                .success()
            {
                return Err("systemctl disable failed".into());
            }
            fs::remove_file(target)?;
        }
        Command::Status => unreachable!(),
    }
    if !process::Command::new("systemctl")
        .arg("daemon-reload")
        .status()?
        .success()
    {
        return Err("systemctl daemon-reload failed".into());
    }
    Ok(())
}
