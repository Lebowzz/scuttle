//! bash, zsh, fish or any POSIX shell in the panes: the user's own (`$SHELL`), started so that it reads their
//! start-up files as usual and then ours, which add `scut` to PATH, wrap `claude`, and report the working directory.

use std::path::{Path, PathBuf};

use portable_pty::CommandBuilder;

/// The command a new pane runs once its shell is up (`command`'s `cmd`), handed over by the start-up files.
const CMD_VAR: &str = "SCUTTLE_CMD";

/// Quote for sh, bash, zsh and fish alike.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn q(p: &Path) -> String {
    quote(&p.to_string_lossy())
}

/// Files the daemon writes to its run dir for the shells to source.
pub fn init_files(dir: &Path, bin_dir: &Path) -> Vec<(PathBuf, String)> {
    let fill = |t: &str| {
        t.replace("@BIN@", &q(bin_dir))
            .replace("@SETTINGS@", &q(&dir.join("settings.json")))
            .replace("@PROMPT@", &q(&dir.join("prompt.md")))
            .replace("@CWD@", &q(&dir.join("cwd")))
            .replace("@INIT@", &q(&dir.join("init.sh")))
            .replace("@ZDOT@", &q(&dir.join("zsh")))
            .replace("@SUBS@", &super::CLAUDE_SUBCOMMANDS.join("|"))
            .replace("@SUBS_FISH@", &super::CLAUDE_SUBCOMMANDS.join(" "))
    };
    vec![
        (dir.join("bin_dir"), bin_dir.to_string_lossy().into_owned()),
        (dir.join("init.sh"), fill(INIT_SH)),
        (dir.join("init.bash"), fill(INIT_BASH)),
        (dir.join("init.fish"), fill(INIT_FISH)),
        (dir.join("zsh").join(".zshenv"), fill(ZSHENV)),
        (dir.join("zsh").join(".zshrc"), fill(ZSHRC)),
    ]
}

/// The daemon's bin dir as recorded in its run dir.
pub fn recorded_bin_dir(dir: &Path) -> Option<PathBuf> {
    std::fs::read_to_string(dir.join("bin_dir")).ok().filter(|s| !s.is_empty()).map(PathBuf::from)
}

/// Common to bash, zsh and other POSIX shells. An alias named `claude` (Claude Code's local install makes one) would
/// win over the function: it is dropped, and the function runs what it stood for.
const INIT_SH: &str = r#"case ":$PATH:" in *:@BIN@:*) ;; *) PATH=@BIN@:"$PATH"; export PATH ;; esac
__scuttle_claude="$(alias claude 2>/dev/null)"
case "$__scuttle_claude" in
  *claude=*) unalias claude; eval "__scuttle_claude=${__scuttle_claude#*claude=}" ;;
  *) __scuttle_claude='command claude' ;;
esac
eval 'claude() {
  case "$1" in
    @SUBS@) eval "$__scuttle_claude \"\$@\"" ;;
    *) eval "$__scuttle_claude --settings \"\$__scuttle_settings\" --append-system-prompt-file \"\$__scuttle_prompt\" \"\$@\"" ;;
  esac
}'
__scuttle_settings=@SETTINGS@
__scuttle_prompt=@PROMPT@
# Report the working directory at every prompt, so the overview can show the git tree of wherever you are.
__scuttle_cwd() { printf %s "$PWD" 2>/dev/null >|@CWD@/"$SCUTTLE_PANE.txt"; }
printf %s "$$" 2>/dev/null >|@CWD@/"$SCUTTLE_PANE.pid"
__scuttle_cwd
__scuttle_cmd="$SCUTTLE_CMD"
unset SCUTTLE_CMD
"#;

/// `bash --rcfile` replaces ~/.bashrc. The pane's command waits for the first prompt: the shell is all set up then.
const INIT_BASH: &str = r#"[ -f ~/.bashrc ] && . ~/.bashrc
. @INIT@
__scuttle_prompt_hook() {
  local st=$? c=$__scuttle_cmd
  __scuttle_cwd
  if [ -n "$c" ]; then __scuttle_cmd=; history -s -- "$c"; eval "$c"; __scuttle_cwd; fi
  return $st
}
if [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a"* ]]; then
  PROMPT_COMMAND=(__scuttle_prompt_hook "${PROMPT_COMMAND[@]}")
else
  PROMPT_COMMAND="__scuttle_prompt_hook${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
fi
"#;

/// zsh reads its files from $ZDOTDIR, which points here while it starts: each of ours reads the user's own.
const ZSHENV: &str = r#"if [[ -n "$SCUTTLE_ZDOTDIR" ]]; then ZDOTDIR="$SCUTTLE_ZDOTDIR"; else unset ZDOTDIR; fi
[[ -f "${ZDOTDIR:-$HOME}/.zshenv" ]] && . "${ZDOTDIR:-$HOME}/.zshenv"
if [[ -o interactive ]]; then
  # .zshenv is where people set their own ZDOTDIR.
  SCUTTLE_ZDOTDIR="$ZDOTDIR"
  ZDOTDIR=@ZDOT@
else
  unset SCUTTLE_ZDOTDIR
fi
"#;

const ZSHRC: &str = r#"if [[ -n "$SCUTTLE_ZDOTDIR" ]]; then ZDOTDIR="$SCUTTLE_ZDOTDIR"; else unset ZDOTDIR; fi
unset SCUTTLE_ZDOTDIR
# A system-wide zshrc may have put the history next to this file.
[[ "$HISTFILE" == @ZDOT@/* ]] && HISTFILE="${ZDOTDIR:-$HOME}/.zsh_history"
[[ -f "${ZDOTDIR:-$HOME}/.zshrc" ]] && . "${ZDOTDIR:-$HOME}/.zshrc"
. @INIT@
__scuttle_precmd() {
  local c=$__scuttle_cmd
  __scuttle_cwd
  if [[ -n "$c" ]]; then __scuttle_cmd=; print -s -- "$c"; eval "$c"; __scuttle_cwd; fi
}
autoload -Uz add-zsh-hook && add-zsh-hook precmd __scuttle_precmd
"#;

const INIT_FISH: &str = r#"contains -- @BIN@ $PATH; or set -gx PATH @BIN@ $PATH
functions -q claude; and functions -c claude __scuttle_claude; or function __scuttle_claude; command claude $argv; end
function claude
  if contains -- "$argv[1]" @SUBS_FISH@
    __scuttle_claude $argv
  else
    __scuttle_claude --settings @SETTINGS@ --append-system-prompt-file @PROMPT@ $argv
  end
end
function __scuttle_cwd --on-event fish_prompt
  printf %s "$PWD" >@CWD@/"$SCUTTLE_PANE.txt" 2>/dev/null
end
printf %s $fish_pid >@CWD@/"$SCUTTLE_PANE.pid" 2>/dev/null
set -g __scuttle_cmd $SCUTTLE_CMD
set -e SCUTTLE_CMD
if test -n "$__scuttle_cmd"
  __scuttle_cwd
  eval $__scuttle_cmd
end
"#;

fn is_exe(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The user's shell; `portable_pty` fills in `$SHELL` from the user database when it is not set.
fn user_shell() -> PathBuf {
    let own = PathBuf::from(CommandBuilder::new_default_prog().get_shell());
    [own, "/bin/bash".into()].into_iter().find(|p| p.is_absolute() && is_exe(p)).unwrap_or_else(|| "/bin/sh".into())
}

/// The shell for a new pane. `init` is the run dir whose init files it loads (None: `scut` is missing, no
/// integration); `cmd` runs once it is up, and the shell stays open after it.
pub fn command(init: Option<&Path>, cmd: Option<&str>) -> CommandBuilder {
    command_for(&user_shell(), init, cmd)
}

fn command_for(shell: &Path, init: Option<&Path>, cmd: Option<&str>) -> CommandBuilder {
    let mut b = CommandBuilder::new(shell);
    b.env_remove(CMD_VAR);
    let Some(dir) = init else {
        if let Some(c) = cmd {
            b.args(["-c", &format!("{c}\nexec {} -i", q(shell))]);
        }
        return b;
    };
    match shell.file_name().and_then(|n| n.to_str()).unwrap_or("") {
        "bash" => {
            b.arg("--rcfile");
            b.arg(dir.join("init.bash"));
        }
        "zsh" => {
            if let Some(z) = std::env::var_os("ZDOTDIR") {
                b.env("SCUTTLE_ZDOTDIR", z);
            }
            b.env("ZDOTDIR", dir.join("zsh"));
        }
        "fish" => {
            b.arg("--init-command");
            b.arg(format!("source {}", q(&dir.join("init.fish"))));
        }
        "sh" | "dash" | "ash" | "ksh" | "ksh93" | "mksh" | "oksh" => {
            // These read the file $ENV names when interactive, and have no hook at the prompt.
            b.env("ENV", dir.join("init.sh"));
            if let Some(c) = cmd {
                b.args(["-c", &format!(". {}\n{c}\nexec {} -i", q(&dir.join("init.sh")), q(shell))]);
            }
            return b;
        }
        // Unknown syntax (nushell, xonsh…): the shell as it is, after the command if there is one.
        _ => {
            if let Some(c) = cmd {
                let mut b = CommandBuilder::new("/bin/sh");
                b.args(["-c", &format!(". {}\n{c}\nexec {}", q(&dir.join("init.sh")), q(shell))]);
                return b;
            }
        }
    }
    if let Some(c) = cmd {
        b.env(CMD_VAR, c);
    }
    b
}

/// The statement that changes to `dir`, for `command`'s `cmd`.
pub fn cd(dir: &str) -> String {
    format!("cd -- {}", quote(dir))
}

/// What to type at a prompt to change to `dir`.
pub fn cd_line(dir: &Path, _cmd: bool) -> String {
    format!("{}\r", cd(&dir.to_string_lossy()))
}

/// Whether the shell of a pane waits at its prompt: it, and not a program it started, has the terminal.
pub fn at_prompt(run_dir: &Path, pane: u64, _name: &str) -> Option<bool> {
    let pid = std::fs::read_to_string(run_dir.join("cwd").join(format!("{pane}.pid"))).ok()?;
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid.trim().parse::<u32>().ok()?)).ok()?;
    has_terminal(&stat).then_some(false)
}

/// From `/proc/<pid>/stat`: the process's group is the terminal's foreground group.
fn has_terminal(stat: &str) -> bool {
    // "pid (name) state ppid pgrp session tty_nr tpgid …"; the name may contain spaces and brackets.
    let Some((_, rest)) = stat.rsplit_once(')') else { return false };
    let f: Vec<&str> = rest.split_whitespace().collect();
    matches!((f.get(2), f.get(5)), (Some(a), Some(b)) if a == b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn cd_commands_quote_paths() {
        assert_eq!(cd_line(Path::new("/it's here"), false), "cd -- '/it'\\''s here'\r");
    }

    #[test]
    fn foreground_shells_are_told_from_busy_ones() {
        assert!(has_terminal("42 (bash) S 1 42 42 34816 42 4194304"));
        assert!(!has_terminal("42 (we ird) name) S 1 42 42 34816 77 4194304"));
        assert!(!has_terminal(""));
    }

    /// Runs each installed shell with the init files, against a `claude` that prints its arguments.
    #[test]
    fn shells_load_the_integration() {
        let root = std::env::temp_dir().join(format!("scuttle shell'test {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (dir, bin, home) = (root.join("run"), root.join("bin"), root.join("home"));
        for d in [&dir.join("cwd"), &dir.join("zsh"), &bin, &home] {
            std::fs::create_dir_all(d).unwrap();
        }
        for (p, t) in init_files(&dir, &bin) {
            std::fs::write(p, t).unwrap();
        }
        assert_eq!(recorded_bin_dir(&dir), Some(bin.clone()));
        let fake = bin.join("claude");
        std::fs::write(&fake, "#!/bin/sh\necho \"[$*]\"\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let flags = format!("--settings {} --append-system-prompt-file {}", dir.join("settings.json").display(), dir.join("prompt.md").display());
        // (shell, script, whether an alias is set up first)
        let init = |f: &str| q(&dir.join(f));
        let mut ran = 0;
        for (shell, source, alias) in [
            ("sh", format!(". {}", init("init.sh")), ""),
            ("bash", format!(". {}", init("init.sh")), ""),
            ("bash", format!("shopt -s expand_aliases\nalias claude='command claude --from-alias'\n. {}", init("init.sh")), "--from-alias "),
            ("zsh", format!(". {}", init("init.sh")), ""),
            ("zsh", format!("setopt aliases\nalias claude='command claude --from-alias'\n. {}", init("init.sh")), "--from-alias "),
            ("fish", format!("source {}", init("init.fish")), ""),
        ] {
            let script = format!("{source}\ncd /\n__scuttle_cwd\nclaude mcp list\nclaude 'a b' c\n");
            let out = Command::new(shell).args(["-c", &script]).env("HOME", &home).env("SCUTTLE_PANE", "7").env("SCUTTLE_CMD", "").output();
            let Ok(out) = out else { continue }; // not installed
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            assert_eq!(text, format!("[{alias}mcp list]\n[{alias}{flags} a b c]\n"), "{shell}: {}", String::from_utf8_lossy(&out.stderr));
            assert_eq!(std::fs::read_to_string(dir.join("cwd/7.txt")).unwrap(), "/", "{shell}");
            assert!(std::fs::read_to_string(dir.join("cwd/7.pid")).unwrap().parse::<u32>().is_ok(), "{shell}");
            ran += 1;
        }
        assert!(ran > 0);
        let _ = std::fs::remove_dir_all(&root);
    }
}
