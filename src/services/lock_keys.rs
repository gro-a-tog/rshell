//! Read keyboard lock indicators from the Linux LED class.

use std::{fs, path::Path};

const LOCK_LEDS: [(&str, &str); 2] = [("capslock", "Caps Lock"), ("numlock", "Num Lock")];

pub fn active() -> [bool; 2] {
    read(Path::new("/sys/class/leds"))
}

fn read(root: &Path) -> [bool; 2] {
    let mut active = [false; 2];
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        for (index, (suffix, _)) in LOCK_LEDS.iter().enumerate() {
            if entry
                .file_name()
                .to_str()
                .and_then(|name| name.rsplit_once("::"))
                .is_some_and(|(device, led)| device.starts_with("input") && led == *suffix)
                && fs::read_to_string(entry.path().join("brightness"))
                    .ok()
                    .and_then(|value| value.trim().parse::<u32>().ok())
                    .is_some_and(|value| value > 0)
            {
                active[index] = true;
            }
        }
    }
    active
}

pub fn labels(active: [bool; 2]) -> impl Iterator<Item = &'static str> {
    LOCK_LEDS
        .into_iter()
        .zip(active)
        .filter_map(|((_, label), on)| on.then_some(label))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_active_keyboard_leds_and_ignores_other_devices() {
        let root = std::env::temp_dir().join(format!("rshell-lock-keys-{}", std::process::id()));
        for (name, value) in [
            ("input0::capslock", "0\n"),
            ("input1::capslock", "1\n"),
            ("input1::numlock", "0\n"),
            ("input1::scrolllock", "1\n"),
            ("other::numlock", "1\n"),
        ] {
            let led = root.join(name);
            fs::create_dir_all(&led).unwrap();
            fs::write(led.join("brightness"), value).unwrap();
        }
        let active = read(&root);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(labels(active).collect::<Vec<_>>(), ["Caps Lock"]);
    }
}
