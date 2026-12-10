use super::{Args, Result, emit};
use serde_json::json;
use usbteroid::model::Device;

pub(in crate::cli) fn public_device(device: &Device) -> serde_json::Value {
    json!(usbteroid::topology::Attachment::from(device))
}

pub(in crate::cli) fn output(args: &Args, kind: &str, data: serde_json::Value) -> Result {
    if args.json {
        emit(kind, data)?;
    } else if !args.quiet && kind == "recovery" {
        let path = data["target"]["path"].as_str().unwrap_or("unknown");
        println!("Device: {}", human(&data["device_name"]));
        println!("USB Path: {path}");
        println!(
            "Before enumeration: {}",
            if data["before"].is_object() {
                "OK"
            } else {
                "UNVERIFIED"
            }
        );
        if let Some(mapping) = data["before_ports"]
            .as_array()
            .and_then(|ports| ports.iter().find(|port| port["path"] == path))
        {
            println!("Companion port mapping: {}", human(&mapping["mapping"]));
        }
        if let Some(pre) = data["hooks"]
            .as_array()
            .and_then(|hooks| hooks.iter().find(|hook| hook[0] == "pre-recovery"))
        {
            println!(
                "Application quiesce: {}",
                if pre[1] == true { "OK" } else { "FAILED" }
            );
        }
        println!(
            "Before speed (Mbps): {}",
            human(&data["before"]["speed_mbps"])
        );
        println!("Expected speed (Mbps): {}", human(&data["expected_mbps"]));
        println!("Strategy: {}", human(&data["strategy"]));
        println!("Command succeeded: {}", human(&data["command_succeeded"]));
        println!(
            "After speed (Mbps): {}",
            human(&data["after"]["speed_mbps"])
        );
        println!("Application data flow: {}", human(&data["data_flow"]));
        println!("Physical VBUS cut: {}", human(&data["physical_vbus"]));
        println!("Cross-port impact: {}", human(&data["cross_port_impact"]));
        if let Some(failure) = data["failure"].as_str() {
            println!("Failure: {failure}");
        }
        println!("Result: {}", human(&data["result"]));
    } else if !args.quiet {
        println!("{}", serde_json::to_string_pretty(&data)?);
    }
    Ok(())
}

fn human(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "UNVERIFIED".into(),
        serde_json::Value::String(value) => value.clone(),
        _ => value.to_string(),
    }
}
