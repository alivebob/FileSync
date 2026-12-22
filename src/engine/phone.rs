// Device type and wire protocol are independent. Android may use PTP and
// cameras may use MTP. Unknown USB devices must not be labelled Android.
use super::{device_key, parse, wpd, Com, Device, Entry};
use anyhow::{ensure, Context, Result};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Profile {
    pub platform: &'static str,
    pub protocol: &'static str,
    pub readonly: bool,
}
impl Profile {
    pub fn require_target(&self) -> Result<()> {
        ensure!(
            !self.readonly,
            "{}은(는) 백업 소스로만 사용할 수 있습니다. 타겟은 PC 폴더를 선택하세요.",
            self.platform
        );
        Ok(())
    }
}

fn classify(id: &str, name: &str, info: &wpd::Properties) -> Profile {
    let id = id.to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    let model = info.model.to_ascii_lowercase();
    let maker = info.maker.to_ascii_lowercase();
    let protocol = info.protocol.to_ascii_lowercase();
    let apple = id.contains("vid_05ac")
        || maker.contains("apple")
        || model.contains("iphone")
        || model.contains("ipad")
        || name.contains("iphone")
        || name.contains("ipad");
    let android = maker.contains("android")
        || model.contains("android")
        || name.contains("android")
        || model.starts_with("sm-")
        || model.contains("pixel")
        || name.contains("galaxy")
        || name.contains("pixel ")
        || (info.phone
            && [
                "samsung",
                "google",
                "xiaomi",
                "oppo",
                "oneplus",
                "vivo",
                "motorola",
                "sony",
                "realme",
                "nothing",
                "lg electronics",
                "asus",
            ]
            .iter()
            .any(|s| maker.contains(s)));
    let platform = if apple {
        if model.contains("ipad") || name.contains("ipad") {
            "iPad"
        } else {
            "iPhone"
        }
    } else if android {
        "Android"
    } else {
        "휴대용 장치"
    };
    let protocol = if protocol.contains("mtp") || protocol.contains("media transfer") {
        "MTP"
    } else if protocol.contains("ptp") || protocol.contains("picture transfer") {
        "PTP"
    } else {
        "USB"
    };
    Profile {
        platform,
        protocol,
        readonly: apple || protocol == "PTP",
    }
}

pub fn detect(d: &Entry, open: Option<&Device>) -> Profile {
    let properties = match open {
        Some(device) => device.properties(),
        None => Device::open(&d.id, false)
            .map(|device| device.properties())
            .unwrap_or_default(),
    };
    classify(&d.id, &d.name, &properties)
}
pub fn lookup(path: &str) -> Result<Entry> {
    let (key, _) = parse(path)?;
    wpd::list()?
        .into_iter()
        .find(|d| device_key(&d.id) == key)
        .context("저장된 휴대폰을 찾지 못했습니다. USB 연결과 잠금 해제를 확인하세요.")
}
pub fn describe(path: &str) -> Result<Profile> {
    let _com = Com::init(false)?;
    Ok(detect(&lookup(path)?, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_type_is_independent_of_protocol() {
        let mut p = wpd::Properties {
            maker: "Samsung".into(),
            phone: true,
            protocol: "MTP".into(),
            ..Default::default()
        };
        let a = classify("usb", "Work", &p);
        assert_eq!(
            (a.platform, a.protocol, a.readonly),
            ("Android", "MTP", false)
        );
        p.protocol = "PTP".into();
        let a = classify("usb", "Work", &p);
        assert_eq!((a.platform, a.protocol), ("Android", "PTP"));
        assert!(a.require_target().is_err());
        let camera = classify(
            "usb",
            "Camera",
            &wpd::Properties {
                protocol: "MTP".into(),
                ..Default::default()
            },
        );
        assert_eq!(camera.platform, "휴대용 장치");
    }
    #[test]
    fn apple_is_source_only_even_with_custom_name() {
        for (id, name, maker, protocol) in [
            ("USB#VID_05AC&PID_12A8", "Work", "", ""),
            ("other", "Travel", "Apple Inc.", "MTP"),
            ("other", "Apple iPhone", "", "PTP"),
        ] {
            let p = classify(
                id,
                name,
                &wpd::Properties {
                    maker: maker.into(),
                    protocol: protocol.into(),
                    ..Default::default()
                },
            );
            assert_eq!(p.platform, "iPhone");
            assert!(p.require_target().is_err());
        }
    }
}
