use std::fs;
use std::path::Path;

const SOURCE: &str = include_str!("pi-rune-automations.ts");

pub fn install(state_dir: &Path) {
    let directory = state_dir.join("extensions");
    let path = directory.join("pi-rune-automations.ts");
    if fs::read_to_string(&path).ok().as_deref() == Some(SOURCE) {
        return;
    }
    if fs::create_dir_all(&directory).is_ok() {
        let _ = fs::write(path, SOURCE);
    }
}
