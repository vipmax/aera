//! Cross-platform shell detection, integration scripts, and `OSC 9280` completion streaming.

use std::borrow::Cow;
use std::path::Path;

/// Maximum number of native completion candidates accepted per `OSC 9280` batch.
pub const MAX_NATIVE_COMPLETION_ITEMS: usize = 100;
const OSC_HEADER: &str = "\x1b]9280;";
const MAX_OSC_PENDING_BYTES: usize = 64 * 1024;

/// Supported shell families for block markers, path escaping, and native completions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ShellKind {
    #[default]
    Zsh,
    Bash,
    Fish,
    Pwsh,
    Unknown,
}

impl ShellKind {
    /// Detects [`ShellKind`] from an executable name or full path (Unix or Windows).
    pub fn detect(shell_path: &str) -> Self {
        let trimmed = shell_path.trim().trim_matches('"');
        let base = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
        let stem = base
            .strip_suffix(".exe")
            .or_else(|| base.strip_suffix(".EXE"))
            .unwrap_or(base);
        if stem.eq_ignore_ascii_case("zsh") {
            Self::Zsh
        } else if stem.eq_ignore_ascii_case("bash") {
            Self::Bash
        } else if stem.eq_ignore_ascii_case("fish") {
            Self::Fish
        } else if stem.eq_ignore_ascii_case("pwsh") || stem.eq_ignore_ascii_case("powershell") {
            Self::Pwsh
        } else {
            Self::Unknown
        }
    }

    /// Resolves the shell executable path and its [`ShellKind`] for the current platform.
    pub fn resolve_shell(shell_override: Option<&str>) -> (String, Self) {
        if let Some(custom) = shell_override.map(str::trim).filter(|s| !s.is_empty()) {
            let owned = custom.to_owned();
            let kind = Self::detect(&owned);
            return (owned, kind);
        }

        #[cfg(unix)]
        {
            if let Ok(env_shell) = std::env::var("SHELL") {
                let trimmed = env_shell.trim();
                if !trimmed.is_empty() {
                    let kind = Self::detect(trimmed);
                    return (trimmed.to_owned(), kind);
                }
            }
            for candidate in ["/bin/zsh", "/bin/bash", "/bin/sh"] {
                if Path::new(candidate).exists() {
                    return (candidate.to_owned(), Self::detect(candidate));
                }
            }
            ("/bin/sh".to_owned(), Self::Unknown)
        }

        #[cfg(windows)]
        {
            if let Some(path_var) = std::env::var_os("PATH") {
                for dir in std::env::split_paths(&path_var) {
                    let pwsh = dir.join("pwsh.exe");
                    if pwsh.is_file() {
                        return (pwsh.to_string_lossy().into_owned(), Self::Pwsh);
                    }
                }
                for dir in std::env::split_paths(&path_var) {
                    let ps = dir.join("powershell.exe");
                    if ps.is_file() {
                        return (ps.to_string_lossy().into_owned(), Self::Pwsh);
                    }
                }
            }
            let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "powershell.exe".to_owned());
            let kind = Self::detect(&comspec);
            (comspec, kind)
        }
    }

    /// Arguments passed when spawning an interactive shell process.
    pub const fn login_args(self) -> &'static [&'static str] {
        match self {
            Self::Zsh | Self::Bash | Self::Fish => &["-l"],
            Self::Pwsh => &["-NoLogo"],
            Self::Unknown => &[],
        }
    }

    /// Line terminator sent to submit a command line in this shell's PTY.
    ///
    /// PowerShell (`PSReadLine`) inside Windows `ConPTY` treats `\r` (Enter) as `AcceptLine`,
    /// whereas `\n` (`Ctrl+J`) enters multi-line continuation (`>> `).
    pub const fn line_ending(self) -> &'static str {
        match self {
            Self::Pwsh => "\r",
            Self::Zsh | Self::Bash | Self::Fish | Self::Unknown => "\n",
        }
    }

    /// Whether this shell supports in-process native `Tab` completion via `OSC 9280`.
    pub const fn supports_native_completion(self) -> bool {
        matches!(self, Self::Zsh | Self::Fish | Self::Pwsh)
    }

    /// Builds the persistent shell startup script for block markers and `OSC 9280` completion.
    pub fn init_script(self, start_marker: &str, prompt_marker: &str) -> String {
        let s_mid = start_marker.len() / 2;
        let p_mid = prompt_marker.len() / 2;
        let (s1, s2) = start_marker.split_at(s_mid);
        let (p1, p2) = prompt_marker.split_at(p_mid);

        match self {
            Self::Zsh => format!(
                "{{\n\
                stty -echo 2>/dev/null; \
                export PAGER=cat GIT_PAGER=cat; \
                unsetopt prompt_cr prompt_sp 2>/dev/null; \
                setopt chase_links 2>/dev/null; \
                __sm='{s1}''{s2}'; \
                __m='{p1}''{p2}'; \
                __aera_preexec() {{ print -n \"\\n${{__sm}}\\n\"; }}; \
                __aera_precmd() {{ print -n \"\\n${{__m}}:$?:$(pwd -P)\\n\"; }}; \
                typeset -ga preexec_functions; \
                preexec_functions+=(__aera_preexec); \
                typeset -ga precmd_functions; \
                precmd_functions+=(__aera_precmd); \
                PROMPT=\"\"; PS1=\"\"; PS2=\"\"; PS3=\"\"; \
                function compadd() {{ \
                    if [[ -z \"$COMPADD_OVERRIDE\" ]]; then \
                        builtin compadd \"$@\"; \
                        return; \
                    fi; \
                    local arg; \
                    for arg in \"$@\"; do \
                        case \"$arg\" in \
                            --) break ;; \
                            -*[OAD]*) builtin compadd \"$@\"; return ;; \
                        esac; \
                    done; \
                    if (( _AERA_EMITTED >= {MAX_NATIVE_COMPLETION_ITEMS} )); then \
                        return 0; \
                    fi; \
                    local -a pfx; \
                    zparseopts -E -a _unused p+:=pfx P+:=pfx 2>/dev/null; \
                    typeset -a hits; \
                    builtin compadd -O hits \"$@\"; \
                    local p=\"${{pfx[-1]:-}}\"; \
                    if [[ \"$p\" == -p || \"$p\" == -P ]]; then p=\"\"; fi; \
                    for h in $hits; do \
                        printf \"\\e]9280;C;%s%s\\a\" \"$p\" \"$h\"; \
                        (( _AERA_EMITTED++ )); \
                        if (( _AERA_EMITTED >= {MAX_NATIVE_COMPLETION_ITEMS} )); then \
                            break; \
                        fi; \
                    done; \
                }}; \
                function __aera_completer() {{ \
                    (( ${{+functions[_generic]}} )) || return 0; \
                    COLUMNS=500 _generic; \
                }}; \
                zle -C __aera_widget list-choices __aera_completer; \
                zstyle \":completion:__aera_widget:*\" list-grouped false; \
                zstyle \":completion:__aera_widget:*\" insert-tab false; \
                zstyle \":completion:*\" completer _complete; \
                function __aera_init() {{ \
                    if (( ! _AERA_ARMED )); then return 0; fi; \
                    _AERA_ARMED=0; \
                    _AERA_EMITTED=0; \
                    BUFFER=\"$_AERA_LINE\"; \
                    CURSOR=${{#BUFFER}}; \
                    printf \"\\e]9280;A;%s\\a\" \"$_AERA_REQ_ID\"; \
                    COMPADD_OVERRIDE=1 zle __aera_widget; \
                    printf \"\\e]9280;B;%s\\a\" \"$_AERA_REQ_ID\"; \
                    BUFFER=\" \"; \
                    CURSOR=1; \
                    zle accept-line; \
                }}; \
                zle -N zle-line-init __aera_init; \
                function __aera_complete() {{ \
                    (( $+functions[compdef] )) || {{ autoload -Uz compinit && compinit -D; }}; \
                    _AERA_REQ_ID=\"$1\"; \
                    _AERA_LINE=\"$2\"; \
                    _AERA_ARMED=1; \
                    {{ select _ in 1; do break; done }} 2>/dev/null; \
                }}; \
                }}\n"
            ),
            Self::Bash => format!(
                "{{\n\
                stty -echo 2>/dev/null; \
                export PAGER=cat GIT_PAGER=cat; \
                __sm='{s1}''{s2}'; \
                __m='{p1}''{p2}'; \
                __aera_in_cmd=0; \
                __aera_preexec() {{ \
                    [ \"$__aera_in_cmd\" = \"0\" ] || return 0; \
                    case \"$BASH_COMMAND\" in __aera_precmd*) return 0;; esac; \
                    __aera_in_cmd=1; \
                    printf '\\n%s\\n' \"$__sm\"; \
                }}; \
                __aera_precmd() {{ \
                    local ec=$?; \
                    __aera_in_cmd=0; \
                    printf '\\n%s:%d:%s\\n' \"$__m\" \"$ec\" \"$(pwd -P)\"; \
                }}; \
                PS1=\"\"; PS2=\"\"; PS3=\"\"; \
                PROMPT_COMMAND=\"__aera_precmd\"; \
                trap '__aera_preexec' DEBUG; \
                }}\n"
            ),
            Self::Fish => format!(
                "begin; \
                stty -echo 2>/dev/null; \
                set -gx PAGER cat; set -gx GIT_PAGER cat; \
                set -g __sm '{s1}''{s2}'; \
                set -g __m '{p1}''{p2}'; \
                function fish_prompt; set -l ec $status; printf '\\n%s:%s:%s\\n' $__m $ec (pwd -P); end; \
                function fish_right_prompt; end; \
                function __aera_preexec --on-event fish_preexec; printf '\\n%s\\n' $__sm; end; \
                function __aera_complete; \
                    printf '\\e]9280;A;%s\\a' $argv[1]; \
                    set -l n 0; \
                    for m in (complete -C $argv[2]); \
                        set n (math $n + 1); \
                        if test $n -gt {MAX_NATIVE_COMPLETION_ITEMS}; break; end; \
                        set -l tok (string split -m1 \\t -- $m)[1]; \
                        printf '\\e]9280;C;%s\\a' $tok; \
                    end; \
                    printf '\\e]9280;B;%s\\a' $argv[1]; \
                end; \
                end\n"
            ),
            Self::Pwsh => format!(
                "& {{ \
                Remove-Module PSReadLine -ErrorAction SilentlyContinue; \
                $env:GIT_PAGER='cat'; \
                $global:__aera_sm='{s1}'+'{s2}'; \
                $global:__aera_m='{p1}'+'{p2}'; \
                function global:prompt {{ \
                    $ok = $?; \
                    $ec = if ($ok) {{ 0 }} elseif ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) {{ $LASTEXITCODE }} else {{ 1 }}; \
                    $global:LASTEXITCODE = 0; \
                    [Console]::Write(\"`n$($global:__aera_m):${{ec}}:$((Get-Location).Path)`n\"); \
                    return ' '; \
                }}; \
                function global:__aera_complete([string]$id, [string]$line) {{ \
                    $esc = [char]27; $bel = [char]7; \
                    [Console]::Write(\"${{esc}}]9280;A;${{id}}${{bel}}\"); \
                    $res = TabExpansion2 -inputScript $line -cursorColumn $line.Length; \
                    $n = 0; \
                    foreach ($m in $res.CompletionMatches) {{ \
                        $n++; \
                        if ($n -gt {MAX_NATIVE_COMPLETION_ITEMS}) {{ break }}; \
                        [Console]::Write(\"${{esc}}]9280;C;$($m.CompletionText)${{bel}}\"); \
                    }}; \
                    [Console]::Write(\"${{esc}}]9280;B;${{id}}${{bel}}\"); \
                }}; \
                }}\r"
            ),
            Self::Unknown => format!(
                "stty -echo 2>/dev/null; \
                export PAGER=cat GIT_PAGER=cat; \
                __sm='{s1}''{s2}'; __m='{p1}''{p2}'; \
                PS1=\"\\n${{__m}}:\\$?:\\$(pwd)\\n\"\n"
            ),
        }
    }

    /// Formats a command dispatch string for shells that require explicit start-marker emission.
    pub fn format_command(self, command: &str) -> String {
        match self {
            Self::Pwsh => format!("[Console]::Write(\"`n$($global:__aera_sm)`n\"); {command}\r"),
            Self::Unknown => format!("printf '\\n%s\\n' \"$__sm\"; {command}\n"),
            Self::Zsh | Self::Bash | Self::Fish => format!("{command}\n"),
        }
    }

    /// Formats a silent working-directory change command.
    pub fn format_cd_command(self, dir: &Path) -> String {
        let raw = dir.to_string_lossy();
        match self {
            Self::Pwsh => {
                let escaped = raw.replace('\'', "''");
                format!("Set-Location -LiteralPath '{escaped}'\r")
            }
            Self::Zsh | Self::Bash | Self::Fish | Self::Unknown => {
                let escaped = raw.replace('\'', "'\\''");
                format!(" cd '{escaped}'\n")
            }
        }
    }

    /// Formats the native completion request command sent to the idle shell PTY.
    pub fn format_complete_invocation(self, req_id: u64, command_line: &str) -> Option<String> {
        match self {
            Self::Zsh => {
                let escaped = escape_double_quoted_posix(command_line);
                Some(format!(" __aera_complete {req_id} \"{escaped}\"\n"))
            }
            Self::Fish => {
                let escaped = command_line.replace('\\', "\\\\").replace('\'', "\\'");
                Some(format!(" __aera_complete {req_id} '{escaped}'\n"))
            }
            Self::Pwsh => {
                let escaped = command_line.replace('\'', "''");
                Some(format!("__aera_complete '{req_id}' '{escaped}'\r"))
            }
            Self::Bash | Self::Unknown => None,
        }
    }

    /// Escapes a filesystem path token according to the active shell dialect.
    pub fn escape_path(self, raw: &str) -> String {
        match self {
            Self::Pwsh => {
                let needs = raw.bytes().any(|b| {
                    matches!(
                        b,
                        b' ' | b'\t'
                            | b'\''
                            | b'"'
                            | b'$'
                            | b'`'
                            | b'&'
                            | b'|'
                            | b';'
                            | b'('
                            | b')'
                            | b'{'
                            | b'}'
                    )
                });
                if !needs {
                    return raw.to_owned();
                }
                let mut out = String::with_capacity(raw.len() + 4);
                for ch in raw.chars() {
                    if matches!(
                        ch,
                        ' ' | '\t'
                            | '\''
                            | '"'
                            | '$'
                            | '`'
                            | '&'
                            | '|'
                            | ';'
                            | '('
                            | ')'
                            | '{'
                            | '}'
                    ) {
                        out.push('`');
                    }
                    out.push(ch);
                }
                out
            }
            Self::Zsh | Self::Bash | Self::Fish | Self::Unknown => {
                let needs = raw.bytes().any(|b| {
                    matches!(
                        b,
                        b' ' | b'\t'
                            | b'\\'
                            | b'"'
                            | b'\''
                            | b'$'
                            | b'`'
                            | b'!'
                            | b'('
                            | b')'
                            | b'['
                            | b']'
                            | b'{'
                            | b'}'
                            | b'&'
                            | b'|'
                            | b';'
                            | b'<'
                            | b'>'
                            | b'*'
                            | b'?'
                            | b'#'
                    )
                });
                if !needs {
                    return raw.to_owned();
                }
                let mut out = String::with_capacity(raw.len() + 4);
                for ch in raw.chars() {
                    if matches!(
                        ch,
                        ' ' | '\t'
                            | '\\'
                            | '"'
                            | '\''
                            | '$'
                            | '`'
                            | '!'
                            | '('
                            | ')'
                            | '['
                            | ']'
                            | '{'
                            | '}'
                            | '&'
                            | '|'
                            | ';'
                            | '<'
                            | '>'
                            | '*'
                            | '?'
                            | '#'
                    ) {
                        out.push('\\');
                    }
                    out.push(ch);
                }
                out
            }
        }
    }
}

fn escape_double_quoted_posix(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' | '"' | '$' | '`' => {
                out.push('\\');
                out.push(ch);
            }
            '\n' | '\r' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out
}

/// Completed batch of native completions parsed from `OSC 9280` control sequences.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeCompletionBatch {
    pub request_id: u64,
    pub items: Vec<String>,
}

/// Streaming parser that strips `\x1b]9280;...(\x07|\x1b\\)` sequences across arbitrary PTY chunks.
#[derive(Clone, Debug, Default)]
pub struct Osc9280Parser {
    pending_osc: String,
    is_capturing: bool,
    active_req_id: u64,
    pending_items: Vec<String>,
}

impl Osc9280Parser {
    /// Clears any incomplete buffered sequence state.
    pub fn reset(&mut self) {
        self.pending_osc.clear();
        self.is_capturing = false;
        self.active_req_id = 0;
        self.pending_items.clear();
    }

    /// Strips `OSC 9280` sequences from `input` and pushes completed batches into `out_batches`.
    ///
    /// Fast path: returns `Cow::Borrowed(input)` with zero allocations when no `OSC 9280` sequence
    /// or partial header prefix is present.
    pub fn filter_chunk<'a>(
        &mut self,
        input: &'a str,
        out_batches: &mut Vec<NativeCompletionBatch>,
    ) -> Cow<'a, str> {
        out_batches.clear();
        if input.is_empty() {
            return Cow::Borrowed(input);
        }

        // Fast path: zero copies for 99.99% of normal terminal output.
        if self.pending_osc.is_empty()
            && !input.contains(OSC_HEADER)
            && tail_osc_prefix_start(input).is_none()
        {
            return Cow::Borrowed(input);
        }

        let source_owned;
        let source: &str = if self.pending_osc.is_empty() {
            input
        } else {
            let mut combined = std::mem::take(&mut self.pending_osc);
            combined.push_str(input);
            source_owned = combined;
            &source_owned
        };

        let mut cleaned = String::with_capacity(source.len());
        let mut cursor = 0usize;
        while cursor < source.len() {
            let rest = &source[cursor..];
            if let Some(rel_start) = rest.find(OSC_HEADER) {
                if rel_start > 0 {
                    cleaned.push_str(&rest[..rel_start]);
                }
                let payload_start = cursor + rel_start + OSC_HEADER.len();
                let after_header = &source[payload_start..];
                if let Some((payload_len, term_len)) = find_osc_terminator(after_header) {
                    let payload = &after_header[..payload_len];
                    self.handle_payload(payload, out_batches);
                    cursor = payload_start + payload_len + term_len;
                } else {
                    // Incomplete OSC 9280 sequence split across PTY chunks.
                    let rem = &source[cursor + rel_start..];
                    if rem.len() <= MAX_OSC_PENDING_BYTES {
                        self.pending_osc.push_str(rem);
                    } else {
                        self.reset();
                    }
                    break;
                }
            } else if let Some(prefix_rel) = tail_osc_prefix_start(rest) {
                if prefix_rel > 0 {
                    cleaned.push_str(&rest[..prefix_rel]);
                }
                self.pending_osc.push_str(&rest[prefix_rel..]);
                break;
            } else {
                cleaned.push_str(rest);
                break;
            }
        }

        Cow::Owned(cleaned)
    }

    fn handle_payload(&mut self, payload: &str, out_batches: &mut Vec<NativeCompletionBatch>) {
        if payload == "A" || payload.starts_with("A;") {
            self.is_capturing = true;
            self.active_req_id = payload
                .strip_prefix("A;")
                .and_then(|id| id.parse::<u64>().ok())
                .unwrap_or(0);
            self.pending_items.clear();
        } else if payload == "B" || payload.starts_with("B;") {
            let end_id = payload
                .strip_prefix("B;")
                .and_then(|id| id.parse::<u64>().ok())
                .unwrap_or(self.active_req_id);
            if self.is_capturing {
                let items = std::mem::take(&mut self.pending_items);
                self.is_capturing = false;
                out_batches.push(NativeCompletionBatch {
                    request_id: end_id,
                    items,
                });
            }
        } else if let Some(raw_item) = payload.strip_prefix("C;")
            && self.is_capturing
            && self.pending_items.len() < MAX_NATIVE_COMPLETION_ITEMS
        {
            let clean = raw_item.trim_matches(['\r', '\n']);
            if !clean.is_empty() && !self.pending_items.iter().any(|existing| existing == clean) {
                self.pending_items.push(clean.to_owned());
            }
        }
    }
}

/// Returns byte index in `s` where a proper non-empty prefix of `OSC_HEADER` starts at the tail.
fn tail_osc_prefix_start(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let max_prefix = (OSC_HEADER.len() - 1).min(bytes.len());
    let start_scan = bytes.len() - max_prefix;
    for idx in start_scan..bytes.len() {
        if bytes[idx] == 0x1b && OSC_HEADER.as_bytes().starts_with(&bytes[idx..]) {
            return Some(idx);
        }
    }
    None
}

/// Finds `(payload_byte_len, terminator_byte_len)` for BEL (`\x07`) or ST (`\x1b\\`).
fn find_osc_terminator(s: &str) -> Option<(usize, usize)> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == 0x07 {
            return Some((i, 1));
        }
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
            return Some((i, 2));
        }
        i += 1;
    }
    None
}
