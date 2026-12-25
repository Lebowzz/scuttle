//! PowerShell (or cmd, without the integration) in the panes.

use std::path::{Path, PathBuf};

use portable_pty::CommandBuilder;

/// Files the daemon writes to its run dir for the shells to source.
pub fn init_files(dir: &Path, bin_dir: &Path) -> Vec<(PathBuf, String)> {
    vec![(dir.join("init.ps1"), init_script(dir, bin_dir))]
}

/// Dot-sourced by every shell pane. Its first line puts `bin_dir` (scut.exe) on PATH; `recorded_bin_dir` reads it back.
fn init_script(dir: &Path, bin_dir: &Path) -> String {
    format!(
        r#"$env:PATH = '{ct_dir};' + $env:PATH
function claude {{
  $real = (Get-Command claude -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source
  if (-not $real) {{ Write-Error 'claude executable not found on PATH'; return }}
  $subs = '{subs}'
  if ($args.Count -gt 0 -and $subs -contains $args[0]) {{ & $real @args; return }}
  & $real --settings '{settings}' --append-system-prompt-file '{prompt}' @args
}}
# Report the working directory at every prompt, so the overview can show the git tree of wherever you are.
if (-not $global:__ct_prompt) {{
  $global:__ct_prompt = $function:prompt
  function global:prompt {{
    try {{ if ((Get-Location).Provider.Name -eq 'FileSystem') {{ [IO.File]::WriteAllText('{cwd}\' + $env:SCUTTLE_PANE + '.txt', (Get-Location).ProviderPath) }} }} catch {{}}
    if ($global:__ct_prompt) {{ & $global:__ct_prompt }} else {{ 'PS ' + (Get-Location) + '> ' }}
  }}
}}
"#,
        ct_dir = bin_dir.to_string_lossy(),
        subs = super::CLAUDE_SUBCOMMANDS.join("','"),
        settings = dir.join("settings.json").display(),
        prompt = dir.join("prompt.md").display(),
        cwd = dir.join("cwd").display(),
    )
}

/// The daemon's bin dir as recorded in the init.ps1 of its run dir (same format since v0.1.0, so this also works
/// for daemons that predate this code and never told the window where they run from).
pub fn recorded_bin_dir(dir: &Path) -> Option<PathBuf> {
    bin_dir_from_init(&std::fs::read_to_string(dir.join("init.ps1")).ok()?)
}

fn bin_dir_from_init(script: &str) -> Option<PathBuf> {
    let rest = script.lines().next()?.strip_prefix("$env:PATH = '")?;
    let dir = &rest[..rest.find(";'")?];
    (!dir.is_empty()).then(|| PathBuf::from(dir))
}

fn default_shell() -> (&'static str, Vec<String>) {
    let on_path = |exe: &str| std::env::var_os("PATH").map(|p| std::env::split_paths(&p).any(|d| d.join(exe).is_file())).unwrap_or(false);
    for cand in ["pwsh.exe", "powershell.exe"] {
        if on_path(cand) {
            return (cand, vec!["-NoLogo".into()]);
        }
    }
    ("cmd.exe", vec![])
}

/// The shell for a new pane. `init` is the run dir whose init files it loads (None: `scut` is missing, no
/// integration); `cmd` runs once it is up, and the shell stays open after it.
pub fn command(init: Option<&Path>, cmd: Option<&str>) -> CommandBuilder {
    let (shell, mut args) = default_shell();
    let init = init.map(|d| format!(". '{}'", d.join("init.ps1").display()));
    let script = match (init, cmd) {
        (Some(i), Some(c)) => Some(format!("{i}; {c}")),
        (i, c) => i.or(c.map(String::from)),
    };
    if shell != "cmd.exe" {
        if let Some(script) = script {
            args.extend(["-NoExit".into(), "-Command".into(), script]);
        }
    }
    let mut b = CommandBuilder::new(shell);
    b.args(args);
    b
}

/// The statement that changes to `dir`, for `command`'s `cmd`.
pub fn cd(dir: &str) -> String {
    format!("Set-Location -LiteralPath '{}'", dir.replace('\'', "''"))
}

/// What to type at a prompt to change to `dir`: PowerShell's way, or cmd's.
pub fn cd_line(dir: &Path, cmd: bool) -> String {
    let d = dir.display().to_string();
    if cmd { format!("cd /d \"{d}\"\r") } else { format!("{}\r", cd(&d)) }
}

/// Whether the shell of a pane waits at its prompt, judged by its console title `name` (true: it is cmd).
pub fn at_prompt(_run_dir: &Path, _pane: u64, name: &str) -> Option<bool> {
    match name.to_ascii_lowercase().as_str() {
        "pwsh" | "powershell" | "" => Some(false),
        "cmd" => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bin_dir_round_trips_through_init_script() {
        let bin = PathBuf::from(r"C:\Users\x\AppData\Local\scuttle\bin");
        let script = init_script(Path::new(r"C:\run\42"), &bin);
        assert_eq!(bin_dir_from_init(&script), Some(bin));
        assert_eq!(bin_dir_from_init("Write-Host hi"), None);
        assert_eq!(bin_dir_from_init(""), None);
    }

    #[test]
    fn cd_commands_quote_paths() {
        assert_eq!(cd_line(Path::new("C:\\it's here"), false), "Set-Location -LiteralPath 'C:\\it''s here'\r");
        assert_eq!(cd_line(Path::new("C:\\a b"), true), "cd /d \"C:\\a b\"\r");
    }
}
