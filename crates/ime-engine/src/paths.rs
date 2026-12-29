use std::path::PathBuf;

/// Resolves the project/application root directory dynamically without hardcoding any machine paths.
/// If running from `<root>/target/debug/` or `<root>/target/release/`, returns `<root>`.
/// Otherwise falls back to the executable's directory or current working directory.
pub fn app_root_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let is_cargo_profile = dir
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.eq_ignore_ascii_case("debug") || s.eq_ignore_ascii_case("release"))
                .unwrap_or(false);
            if is_cargo_profile {
                if let Some(target_dir) = dir.parent() {
                    if target_dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|s| s.eq_ignore_ascii_case("target"))
                        .unwrap_or(false)
                    {
                        if let Some(root) = target_dir.parent() {
                            return root.to_path_buf();
                        }
                    }
                }
            }
            return dir.to_path_buf();
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}
