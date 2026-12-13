//! Safe post-download external command hook runner.
//!
//! Expands `%N`, `%F`, `%D`, `%I`, `%L`, and `%T` placeholders directly into
//! discrete argv elements passed to `std::process::Command::new(program).args(...)`,
//! completely avoiding shell interpolation and command-injection vulnerabilities.

use std::process::Command;

/// Configuration for a user-defined external command hook.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HookConfig {
    pub enabled: bool,
    /// Executable path or binary name (never invoked through a shell).
    pub program: String,
    /// Discrete argument templates supporting `%N`, `%F`, `%D`, `%I`, `%L`, `%T`.
    #[serde(default)]
    pub args: Vec<String>,
}

/// Contextual torrent values available for hook template expansion.
#[derive(Debug, Clone, Default)]
pub struct HookContext {
    /// `%N` — Torrent display name.
    pub name: String,
    /// `%F` — Full path to primary content file or root folder.
    pub content_path: String,
    /// `%D` — Save directory.
    pub save_dir: String,
    /// `%I` — Info-hash hex string.
    pub info_hash: String,
    /// `%L` — Assigned category (empty if uncategorized).
    pub category: String,
    /// `%T` — Primary tracker URL.
    pub tracker: String,
}

/// Expands placeholder tokens in `cfg.args` using `ctx` without invoking any shell.
pub fn expand_hook_args(cfg: &HookConfig, ctx: &HookContext) -> Vec<String> {
    cfg.args
        .iter()
        .map(|arg| {
            arg.replace("%N", &ctx.name)
                .replace("%F", &ctx.content_path)
                .replace("%D", &ctx.save_dir)
                .replace("%I", &ctx.info_hash)
                .replace("%L", &ctx.category)
                .replace("%T", &ctx.tracker)
        })
        .collect()
}

/// Spawns the configured hook command in the background if enabled and non-empty.
pub fn run_hook(cfg: &HookConfig, ctx: &HookContext) -> Result<(), String> {
    if !cfg.enabled || cfg.program.trim().is_empty() {
        return Ok(());
    }
    let expanded = expand_hook_args(cfg, ctx);
    Command::new(cfg.program.trim())
        .args(&expanded)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Failed to launch hook '{}': {}", cfg.program, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hook_arg_expansion_preserves_metacharacters_as_literal_argv() {
        let cfg = HookConfig {
            enabled: true,
            program: "notify-script".into(),
            args: vec![
                "--name".into(),
                "%N".into(),
                "--path=%F".into(),
                "--hash".into(),
                "%I".into(),
                "--cat".into(),
                "%L".into(),
            ],
        };
        let ctx = HookContext {
            name: "Movie; rm -rf / $(evil)".into(),
            content_path: "/dl/Movie.mkv".into(),
            save_dir: "/dl".into(),
            info_hash: "deadbeef".into(),
            category: "Movies".into(),
            tracker: "https://tracker.example/announce".into(),
        };
        let args = expand_hook_args(&cfg, &ctx);
        assert_eq!(
            args,
            vec![
                "--name",
                "Movie; rm -rf / $(evil)",
                "--path=/dl/Movie.mkv",
                "--hash",
                "deadbeef",
                "--cat",
                "Movies",
            ]
        );
    }
}
