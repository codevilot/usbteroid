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

pub(super) fn logs(json: bool, device: Option<&str>) -> super::Result {
    let output = cfg!(target_os = "linux")
        .then(|| {
            std::process::Command::new("journalctl")
                .args([
                    "--unit=usbteroid.service",
                    "--lines=256",
                    "--output=cat",
                    "--no-pager",
                    "--quiet",
                ])
                .output()
        })
        .and_then(std::result::Result::ok)
        .filter(|output| output.status.success());
    let events: Vec<serde_json::Value> = output
        .iter()
        .flat_map(|output| {
            output
                .stdout
                .split(|&byte| byte == b'\n')
                .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
                .filter(|event| {
                    event["schema_version"] == 1
                        && event["type"] == "event"
                        && device.is_none_or(|path| event["data"]["event"]["path"] == path)
                })
                .collect::<Vec<_>>()
        })
        .collect();
    if json {
        super::emit(
            "logs",
            serde_json::json!({"source": "systemd-journal", "available": output.is_some(), "events": events}),
        )
    } else {
        if output.is_none() {
            println!("Systemd journal unavailable. Watch emits session events.");
        } else if events.is_empty() {
            println!("No USBteroid service events found.");
        } else {
            for event in events {
                println!("{}", event["data"]["event"]);
            }
        }
        Ok(())
    }
}
