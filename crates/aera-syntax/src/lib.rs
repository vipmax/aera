//! Lightweight line-oriented syntax highlighter and language normalization
//! with stateful multiline comment support.

use std::ops::Range;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenType {
    Plain = 0,
    Keyword = 1,
    Type = 2,
    Function = 3,
    String = 4,
    Number = 5,
    Comment = 6,
    Property = 7,
    Operator = 8,
    Punctuation = 9,
}

impl TokenType {
    #[inline]
    const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Keyword,
            2 => Self::Type,
            3 => Self::Function,
            4 => Self::String,
            5 => Self::Number,
            6 => Self::Comment,
            7 => Self::Property,
            8 => Self::Operator,
            9 => Self::Punctuation,
            _ => Self::Plain,
        }
    }
}

/// Compact syntax highlight token span (4 bytes: 16 spans per 64-byte cache line).
///
/// Spans returned by [`SyntaxHighlighter::tokenize_line`] are contiguous from byte `0`
/// of the tokenized line. The top 4 bits store [`TokenType`] and the bottom 28 bits
/// store the token byte length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HighlightSpan(u32);

const _: () = assert!(std::mem::size_of::<HighlightSpan>() == 4);

impl HighlightSpan {
    const LEN_MASK: u32 = 0x0FFF_FFFF;

    #[inline]
    pub fn new(len: usize, token_type: TokenType) -> Self {
        let clamped = len.min(Self::LEN_MASK as usize) as u32;
        Self(clamped | ((token_type as u32) << 28))
    }

    #[inline]
    pub const fn len(self) -> usize {
        (self.0 & Self::LEN_MASK) as usize
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        (self.0 & Self::LEN_MASK) == 0
    }

    #[inline]
    pub const fn token_type(self) -> TokenType {
        TokenType::from_u8((self.0 >> 28) as u8)
    }
}

/// Cross-line lexer state preserved between consecutive lines of a file or code block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LexerState {
    /// Normal code context.
    #[default]
    Normal,
    /// Inside a `/* ... */` block comment with nesting depth (`>= 1`).
    BlockComment(u16),
    /// Inside an HTML `<!-- ... -->` comment.
    HtmlComment,
}

#[derive(Clone, Copy, Debug)]
pub struct SyntaxHighlighter;

fn supports_c_block_comments(language: &str) -> bool {
    !matches!(
        language,
        "python" | "shell" | "yaml" | "toml" | "ruby" | "markdown" | "diff" | "plaintext" | "html"
    )
}

fn supports_nested_block_comments(language: &str) -> bool {
    matches!(language, "rust" | "swift" | "kotlin")
}

fn supports_html_comments(language: &str) -> bool {
    matches!(language, "html" | "markdown")
}

/// Scans a Rust character literal starting at `bytes[start] == b'\''`.
/// Returns the end byte index (exclusive) if it is a valid char literal, or `None`
/// if `'` starts a lifetime (e.g. `'a`, `'static`).
fn scan_rust_char_literal(bytes: &[u8], start: usize) -> Option<usize> {
    let len = bytes.len();
    if start + 2 >= len {
        return None;
    }
    if bytes[start + 1] == b'\\' {
        // Escaped char: '\n', '\'', '\x7f', '\u{1234}'
        let mut i = start + 2;
        if i >= len {
            return None;
        }
        i += 1;
        while i < len && i <= start + 12 {
            if bytes[i] == b'\'' {
                return Some(i + 1);
            }
            if bytes[i] == b'\n' || bytes[i] == b' ' {
                return None;
            }
            i += 1;
        }
        return None;
    }
    // Single UTF-8 char followed by closing `'` (max 4 UTF-8 bytes)
    let mut i = start + 1;
    let max_end = (start + 5).min(len - 1);
    while i <= max_end {
        if bytes[i] == b'\'' && i > start + 1 {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

impl SyntaxHighlighter {
    pub fn detect_language(path: &str) -> &'static str {
        let p = std::path::Path::new(path);
        let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
        match ext.to_ascii_lowercase().as_str() {
            "rs" => "rust",
            "swift" => "swift",
            "ts" | "tsx" => "typescript",
            "js" | "jsx" | "mjs" | "cjs" => "javascript",
            "py" | "pyw" => "python",
            "go" => "go",
            "c" | "h" => "c",
            "cpp" | "cc" | "cxx" | "hpp" | "hxx" => "cpp",
            "java" => "java",
            "kt" | "kts" => "kotlin",
            "rb" => "ruby",
            "sh" | "bash" | "zsh" => "shell",
            "json" => "json",
            "toml" => "toml",
            "yaml" | "yml" => "yaml",
            "html" | "htm" => "html",
            "css" | "scss" | "sass" | "less" => "css",
            "md" | "markdown" => "markdown",
            "diff" | "patch" => "diff",
            _ => {
                let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                match name.to_ascii_lowercase().as_str() {
                    "cargo.lock" | "cargo.toml" => "toml",
                    "package.json" | "tsconfig.json" => "json",
                    "dockerfile" => "dockerfile",
                    _ => "plaintext",
                }
            }
        }
    }

    /// Tokenizes a single line assuming [`LexerState::Normal`] at line start.
    pub fn tokenize(line: &str, language: &'static str) -> Vec<HighlightSpan> {
        Self::tokenize_line(line, language, LexerState::Normal).0
    }

    /// Computes only the ending [`LexerState`] after scanning `line`, without allocating spans.
    pub fn advance_state(line: &str, language: &'static str, state: LexerState) -> LexerState {
        Self::scan_line::<false, _>(line, language, state, |_, _| {})
    }

    /// Streams contiguous `(range, TokenType)` tokens for a single line without intermediate allocations,
    /// returning the [`LexerState`] carried into the next line.
    #[inline]
    pub fn for_each_token<F>(
        line: &str,
        language: &'static str,
        initial_state: LexerState,
        emit: F,
    ) -> LexerState
    where
        F: FnMut(Range<usize>, TokenType),
    {
        Self::scan_line::<true, F>(line, language, initial_state, emit)
    }

    /// Tokenizes a single line into a reusable `out` buffer starting from `initial_state`,
    /// returning the [`LexerState`] carried into the next line.
    pub fn tokenize_line_into(
        line: &str,
        language: &'static str,
        initial_state: LexerState,
        out: &mut Vec<HighlightSpan>,
    ) -> LexerState {
        out.clear();
        Self::for_each_token(line, language, initial_state, |range, token_type| {
            out.push(HighlightSpan::new(range.len(), token_type));
        })
    }

    /// Tokenizes a single line starting from `initial_state`, returning the line's
    /// highlight spans and the [`LexerState`] carried into the next line.
    pub fn tokenize_line(
        line: &str,
        language: &'static str,
        initial_state: LexerState,
    ) -> (Vec<HighlightSpan>, LexerState) {
        let mut spans = Vec::new();
        let state = Self::tokenize_line_into(line, language, initial_state, &mut spans);
        (spans, state)
    }

    fn scan_line<const EMIT: bool, F>(
        line: &str,
        language: &'static str,
        initial_state: LexerState,
        mut emit: F,
    ) -> LexerState
    where
        F: FnMut(Range<usize>, TokenType),
    {
        let bytes = line.as_bytes();
        let len = bytes.len();
        let mut i = 0;
        let mut state = initial_state;
        let c_block = supports_c_block_comments(language);
        let nested_block = supports_nested_block_comments(language);
        let html_comments = supports_html_comments(language);

        while i < len {
            match state {
                LexerState::BlockComment(mut depth) => {
                    let start = i;
                    while i < len {
                        if nested_block && i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                            depth = depth.saturating_add(1);
                            i += 2;
                            continue;
                        }
                        if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                            i += 2;
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                break;
                            }
                            continue;
                        }
                        i += 1;
                    }
                    if EMIT {
                        emit(start..i, TokenType::Comment);
                    }
                    state = if depth == 0 {
                        LexerState::Normal
                    } else {
                        LexerState::BlockComment(depth)
                    };
                    continue;
                }
                LexerState::HtmlComment => {
                    let start = i;
                    let mut closed = false;
                    while i < len {
                        if i + 2 < len
                            && bytes[i] == b'-'
                            && bytes[i + 1] == b'-'
                            && bytes[i + 2] == b'>'
                        {
                            i += 3;
                            closed = true;
                            break;
                        }
                        i += 1;
                    }
                    if EMIT {
                        emit(start..i, TokenType::Comment);
                    }
                    state = if closed {
                        LexerState::Normal
                    } else {
                        LexerState::HtmlComment
                    };
                    continue;
                }
                LexerState::Normal => {}
            }

            let b = bytes[i];

            // HTML comments: <!-- ... -->
            if html_comments
                && i + 3 < len
                && bytes[i] == b'<'
                && bytes[i + 1] == b'!'
                && bytes[i + 2] == b'-'
                && bytes[i + 3] == b'-'
            {
                let start = i;
                i += 4;
                let mut closed = false;
                while i < len {
                    if i + 2 < len
                        && bytes[i] == b'-'
                        && bytes[i + 1] == b'-'
                        && bytes[i + 2] == b'>'
                    {
                        i += 3;
                        closed = true;
                        break;
                    }
                    i += 1;
                }
                if EMIT {
                    emit(start..i, TokenType::Comment);
                }
                if !closed {
                    state = LexerState::HtmlComment;
                }
                continue;
            }

            // Block comments: /* ... */ (with nesting for Rust/Swift/Kotlin)
            if c_block && b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                let start = i;
                i += 2;
                let mut depth: u16 = 1;
                while i < len {
                    if nested_block && i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                        depth = depth.saturating_add(1);
                        i += 2;
                        continue;
                    }
                    if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        i += 2;
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            break;
                        }
                        continue;
                    }
                    i += 1;
                }
                if EMIT {
                    emit(start..i, TokenType::Comment);
                }
                if depth > 0 {
                    state = LexerState::BlockComment(depth);
                }
                continue;
            }

            // Line comments: // or #
            if (b == b'/' && i + 1 < len && bytes[i + 1] == b'/')
                || (matches!(language, "python" | "shell" | "yaml" | "toml" | "ruby") && b == b'#')
            {
                if EMIT {
                    emit(i..len, TokenType::Comment);
                }
                break;
            }

            // Rust lifetimes vs char literals: don't treat `'a` as an unclosed string
            if b == b'\'' && language == "rust" {
                if let Some(end) = scan_rust_char_literal(bytes, i) {
                    if EMIT {
                        emit(i..end, TokenType::String);
                    }
                    i = end;
                } else {
                    let start = i;
                    i += 1;
                    while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                        i += 1;
                    }
                    if EMIT {
                        emit(start..i, TokenType::Type);
                    }
                }
                continue;
            }

            // Strings: "..." or '...' or `...`
            if b == b'"' || b == b'\'' || b == b'`' {
                let quote = b;
                let start = i;
                i += 1;
                while i < len {
                    if bytes[i] == b'\\' && i + 1 < len {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == quote {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                if EMIT {
                    emit(start..i, TokenType::String);
                }
                continue;
            }

            // Numbers: 0..9 or .[0-9]
            if b.is_ascii_digit() || (b == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit()) {
                let start = i;
                i += 1;
                while i < len
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_')
                {
                    i += 1;
                }
                if EMIT {
                    emit(start..i, TokenType::Number);
                }
                continue;
            }

            // Identifiers / keywords / types
            if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
                let start = i;
                i += 1;
                while i < len
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
                {
                    i += 1;
                }
                if EMIT {
                    let word = &line[start..i];
                    let mut next_idx = i;
                    while next_idx < len && bytes[next_idx].is_ascii_whitespace() {
                        next_idx += 1;
                    }
                    let next_b = bytes.get(next_idx).copied();
                    let token_type = Self::classify_word(word, language, next_b);
                    emit(start..i, token_type);
                }
                continue;
            }

            // Operators
            if b"+-*/%=!<>|&^~?".contains(&b) {
                let start = i;
                i += 1;
                while i < len && b"+-*/%=!<>|&^~?".contains(&bytes[i]) {
                    // Stop before `/*` or `//` so comments aren't swallowed as operators
                    if bytes[i] == b'/'
                        && i + 1 < len
                        && (bytes[i + 1] == b'/' || (c_block && bytes[i + 1] == b'*'))
                    {
                        break;
                    }
                    // Stop before `<!--` in HTML/Markdown
                    if html_comments
                        && bytes[i] == b'<'
                        && i + 3 < len
                        && bytes[i + 1] == b'!'
                        && bytes[i + 2] == b'-'
                        && bytes[i + 3] == b'-'
                    {
                        break;
                    }
                    i += 1;
                }
                if EMIT {
                    emit(start..i, TokenType::Operator);
                }
                continue;
            }

            // Punctuation
            if b".,;:(){}[]".contains(&b) {
                if EMIT {
                    emit(i..(i + 1), TokenType::Punctuation);
                }
                i += 1;
                continue;
            }

            // Whitespace or unknown characters
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_whitespace()
                    || (!bytes[i].is_ascii_alphanumeric()
                        && !b"+-*/%=!<>|&^~?.,;:(){}[]\"'`/#".contains(&bytes[i])))
            {
                i += 1;
            }
            if EMIT {
                emit(start..i, TokenType::Plain);
            }
        }

        state
    }

    fn classify_word(word: &str, language: &'static str, next_b: Option<u8>) -> TokenType {
        let is_keyword = match language {
            "rust" => matches!(
                word,
                "as" | "break"
                    | "const"
                    | "continue"
                    | "crate"
                    | "else"
                    | "enum"
                    | "extern"
                    | "false"
                    | "fn"
                    | "for"
                    | "if"
                    | "impl"
                    | "in"
                    | "let"
                    | "loop"
                    | "match"
                    | "mod"
                    | "move"
                    | "mut"
                    | "pub"
                    | "ref"
                    | "return"
                    | "self"
                    | "Self"
                    | "static"
                    | "struct"
                    | "super"
                    | "trait"
                    | "true"
                    | "type"
                    | "unsafe"
                    | "use"
                    | "where"
                    | "while"
                    | "async"
                    | "await"
                    | "dyn"
                    | "yield"
                    | "default"
            ),
            "swift" => matches!(
                word,
                "func"
                    | "class"
                    | "struct"
                    | "enum"
                    | "protocol"
                    | "extension"
                    | "let"
                    | "var"
                    | "import"
                    | "public"
                    | "private"
                    | "fileprivate"
                    | "internal"
                    | "open"
                    | "static"
                    | "final"
                    | "mutating"
                    | "return"
                    | "if"
                    | "else"
                    | "guard"
                    | "switch"
                    | "case"
                    | "default"
                    | "for"
                    | "in"
                    | "while"
                    | "repeat"
                    | "break"
                    | "continue"
                    | "fallthrough"
                    | "try"
                    | "catch"
                    | "throw"
                    | "throws"
                    | "rethrows"
                    | "async"
                    | "await"
                    | "actor"
                    | "some"
                    | "any"
                    | "self"
                    | "Self"
                    | "nil"
                    | "true"
                    | "false"
                    | "where"
                    | "init"
                    | "deinit"
                    | "subscript"
                    | "typealias"
                    | "associatedtype"
                    | "defer"
                    | "as"
                    | "is"
            ),
            "typescript" | "javascript" => matches!(
                word,
                "function"
                    | "class"
                    | "interface"
                    | "type"
                    | "const"
                    | "let"
                    | "var"
                    | "import"
                    | "export"
                    | "from"
                    | "default"
                    | "return"
                    | "if"
                    | "else"
                    | "switch"
                    | "case"
                    | "for"
                    | "while"
                    | "do"
                    | "break"
                    | "continue"
                    | "try"
                    | "catch"
                    | "finally"
                    | "throw"
                    | "async"
                    | "await"
                    | "new"
                    | "this"
                    | "null"
                    | "undefined"
                    | "true"
                    | "false"
                    | "typeof"
                    | "instanceof"
                    | "as"
                    | "is"
                    | "package"
                    | "private"
                    | "protected"
                    | "public"
                    | "readonly"
            ),
            "c" | "cpp" => matches!(
                word,
                "auto"
                    | "break"
                    | "case"
                    | "const"
                    | "continue"
                    | "default"
                    | "do"
                    | "else"
                    | "enum"
                    | "extern"
                    | "for"
                    | "goto"
                    | "if"
                    | "inline"
                    | "register"
                    | "restrict"
                    | "return"
                    | "sizeof"
                    | "static"
                    | "struct"
                    | "switch"
                    | "typedef"
                    | "union"
                    | "volatile"
                    | "while"
                    | "class"
                    | "namespace"
                    | "template"
                    | "typename"
                    | "using"
                    | "public"
                    | "private"
                    | "protected"
                    | "virtual"
                    | "override"
                    | "constexpr"
                    | "nullptr"
                    | "true"
                    | "false"
            ),
            "python" => matches!(
                word,
                "def"
                    | "class"
                    | "import"
                    | "from"
                    | "return"
                    | "if"
                    | "elif"
                    | "else"
                    | "for"
                    | "while"
                    | "break"
                    | "continue"
                    | "try"
                    | "except"
                    | "finally"
                    | "raise"
                    | "with"
                    | "as"
                    | "yield"
                    | "async"
                    | "await"
                    | "lambda"
                    | "pass"
                    | "True"
                    | "False"
                    | "None"
                    | "self"
                    | "cls"
            ),
            "go" => matches!(
                word,
                "func"
                    | "package"
                    | "import"
                    | "type"
                    | "struct"
                    | "interface"
                    | "return"
                    | "if"
                    | "else"
                    | "switch"
                    | "case"
                    | "default"
                    | "for"
                    | "range"
                    | "break"
                    | "continue"
                    | "var"
                    | "const"
                    | "go"
                    | "chan"
                    | "select"
                    | "defer"
                    | "nil"
                    | "true"
                    | "false"
            ),
            _ => matches!(
                word,
                "fn" | "func"
                    | "function"
                    | "def"
                    | "class"
                    | "struct"
                    | "enum"
                    | "let"
                    | "var"
                    | "const"
                    | "return"
                    | "if"
                    | "else"
                    | "for"
                    | "while"
                    | "import"
                    | "export"
                    | "public"
                    | "private"
                    | "true"
                    | "false"
                    | "null"
                    | "nil"
            ),
        };

        if is_keyword {
            return TokenType::Keyword;
        }

        let is_primitive_type = matches!(
            word,
            "u8" | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "f32"
                | "f64"
                | "bool"
                | "char"
                | "str"
                | "c_void"
                | "void"
                | "int"
                | "float"
                | "double"
                | "long"
                | "short"
                | "unsigned"
                | "signed"
                | "size_t"
                | "int32_t"
                | "uint32_t"
                | "int64_t"
                | "uint64_t"
                | "int16_t"
                | "uint16_t"
                | "int8_t"
                | "uint8_t"
                | "number"
                | "string"
                | "boolean"
                | "any"
                | "never"
                | "unknown"
                | "Some"
                | "None"
                | "Ok"
                | "Err"
        );

        if is_primitive_type {
            return TokenType::Type;
        }

        if let Some(first) = word.chars().next()
            && first.is_uppercase()
        {
            return TokenType::Type;
        }

        if next_b == Some(b'(') {
            return TokenType::Function;
        }

        TokenType::Plain
    }
}

/// Normalizes a Markdown fenced code block info string or language alias to a canonical
/// language identifier accepted by [`SyntaxHighlighter::tokenize`].
pub fn normalize_code_language(lang: &str) -> &'static str {
    let trimmed = lang.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "rust" | "rs" => "rust",
        "swift" => "swift",
        "typescript" | "ts" | "tsx" => "typescript",
        "javascript" | "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "python" | "py" | "pyw" => "python",
        "go" | "golang" => "go",
        "c" | "h" => "c",
        "cpp" | "c++" | "cc" | "cxx" | "hpp" | "hxx" => "cpp",
        "java" => "java",
        "kotlin" | "kt" | "kts" => "kotlin",
        "ruby" | "rb" => "ruby",
        "shell" | "sh" | "bash" | "zsh" => "shell",
        "json" | "jsonc" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "html" | "htm" => "html",
        "css" | "scss" | "sass" | "less" => "css",
        "markdown" | "md" => "markdown",
        "diff" | "patch" => "diff",
        "dockerfile" => "dockerfile",
        "" => "plaintext",
        _ => SyntaxHighlighter::detect_language(&format!("code.{trimmed}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span_ranges(spans: &[HighlightSpan]) -> Vec<(Range<usize>, TokenType)> {
        let mut cursor = 0;
        let mut out = Vec::with_capacity(spans.len());
        for &span in spans {
            let end = cursor + span.len();
            out.push((cursor..end, span.token_type()));
            cursor = end;
        }
        out
    }

    #[test]
    fn highlight_span_is_four_bytes() {
        assert_eq!(std::mem::size_of::<HighlightSpan>(), 4);
        let span = HighlightSpan::new(1234, TokenType::Property);
        assert_eq!(span.len(), 1234);
        assert!(!span.is_empty());
        assert_eq!(span.token_type(), TokenType::Property);
    }

    #[test]
    fn detects_and_normalizes_common_languages() {
        assert_eq!(SyntaxHighlighter::detect_language("src/main.rs"), "rust");
        assert_eq!(SyntaxHighlighter::detect_language("Cargo.toml"), "toml");
        assert_eq!(
            SyntaxHighlighter::detect_language("Dockerfile"),
            "dockerfile"
        );
        assert_eq!(
            SyntaxHighlighter::detect_language("unknown.xyz"),
            "plaintext"
        );

        assert_eq!(normalize_code_language("RS"), "rust");
        assert_eq!(normalize_code_language("c++"), "cpp");
        assert_eq!(normalize_code_language("jsonc"), "json");
        assert_eq!(normalize_code_language("  "), "plaintext");
    }

    #[test]
    fn tokenizes_rust_keywords_types_functions_strings_numbers_and_comments() {
        let line = r#"pub fn run(n: usize) -> Result<String, i32> { let s = "hi"; 42 } // ok"#;
        let spans = SyntaxHighlighter::tokenize(line, "rust");
        let ranges = span_ranges(&spans);
        let find_tok = |needle: &str| {
            let start = line.find(needle).expect("needle");
            ranges
                .iter()
                .find(|(r, _)| *r == (start..(start + needle.len())))
                .map(|(_, tok)| *tok)
        };
        assert_eq!(find_tok("pub"), Some(TokenType::Keyword));
        assert_eq!(find_tok("fn"), Some(TokenType::Keyword));
        assert_eq!(find_tok("run"), Some(TokenType::Function));
        assert_eq!(find_tok("usize"), Some(TokenType::Type));
        assert_eq!(find_tok("Result"), Some(TokenType::Type));
        assert_eq!(find_tok(r#""hi""#), Some(TokenType::String));
        assert_eq!(find_tok("42"), Some(TokenType::Number));
        assert_eq!(find_tok("// ok"), Some(TokenType::Comment));

        let mut streamed = Vec::new();
        let state =
            SyntaxHighlighter::for_each_token(line, "rust", LexerState::Normal, |r, tok| {
                streamed.push((r, tok));
            });
        assert_eq!(state, LexerState::Normal);
        assert_eq!(streamed, ranges);
    }

    #[test]
    fn python_hash_comments_are_recognized() {
        let line = "def foo(): # comment";
        let spans = SyntaxHighlighter::tokenize(line, "python");
        assert_eq!(
            spans.last().map(|s| s.token_type()),
            Some(TokenType::Comment)
        );
    }

    #[test]
    fn multiline_c_style_block_comments_carry_state_across_lines() {
        let lines = [
            "let a = 1; /* start comment",
            "still inside comment fn not_a_keyword()",
            "end comment */ let b = 2;",
        ];
        let mut state = LexerState::Normal;

        let (s0, next) = SyntaxHighlighter::tokenize_line(lines[0], "typescript", state);
        assert_eq!(
            SyntaxHighlighter::advance_state(lines[0], "typescript", state),
            next
        );
        state = next;
        assert_eq!(state, LexerState::BlockComment(1));
        let r0 = span_ranges(&s0);
        assert_eq!(r0.last().map(|(_, t)| *t), Some(TokenType::Comment));
        assert_eq!(
            &lines[0][r0.last().expect("comment").0.clone()],
            "/* start comment"
        );

        let (s1, next) = SyntaxHighlighter::tokenize_line(lines[1], "typescript", state);
        assert_eq!(
            SyntaxHighlighter::advance_state(lines[1], "typescript", state),
            next
        );
        state = next;
        assert_eq!(state, LexerState::BlockComment(1));
        let r1 = span_ranges(&s1);
        assert_eq!(r1.len(), 1);
        assert_eq!(r1[0].1, TokenType::Comment);
        assert_eq!(r1[0].0, 0..lines[1].len());

        let (s2, next) = SyntaxHighlighter::tokenize_line(lines[2], "typescript", state);
        assert_eq!(
            SyntaxHighlighter::advance_state(lines[2], "typescript", state),
            next
        );
        state = next;
        assert_eq!(state, LexerState::Normal);
        let r2 = span_ranges(&s2);
        assert_eq!(r2[0].1, TokenType::Comment);
        assert_eq!(&lines[2][r2[0].0.clone()], "end comment */");
        assert!(
            r2.iter()
                .any(|(r, t)| &lines[2][r.clone()] == "let" && *t == TokenType::Keyword)
        );
    }

    #[test]
    fn nested_block_comments_work_in_rust_and_not_in_c() {
        let (s_open, st_rs) = SyntaxHighlighter::tokenize_line(
            "/* outer /* inner */ still comment",
            "rust",
            LexerState::Normal,
        );
        assert_eq!(st_rs, LexerState::BlockComment(1));
        assert_eq!(s_open.len(), 1);
        assert_eq!(s_open[0].token_type(), TokenType::Comment);

        let (s_close, st_rs2) = SyntaxHighlighter::tokenize_line("done */ fn ok()", "rust", st_rs);
        assert_eq!(st_rs2, LexerState::Normal);
        assert_eq!(s_close[0].token_type(), TokenType::Comment);
        assert!(s_close.iter().any(|s| s.token_type() == TokenType::Keyword));

        // In C, the first `*/` closes the block comment.
        let (c_spans, c_state) = SyntaxHighlighter::tokenize_line(
            "/* outer /* inner */ int x;",
            "c",
            LexerState::Normal,
        );
        assert_eq!(c_state, LexerState::Normal);
        assert!(c_spans.iter().any(|s| s.token_type() == TokenType::Type));
    }

    #[test]
    fn strings_line_comments_and_rust_lifetimes_do_not_trigger_block_comments() {
        let (_, st1) = SyntaxHighlighter::tokenize_line(
            r#"let s = "/* not a comment";"#,
            "rust",
            LexerState::Normal,
        );
        assert_eq!(st1, LexerState::Normal);

        let (_, st2) = SyntaxHighlighter::tokenize_line(
            "// line comment /* not block",
            "rust",
            LexerState::Normal,
        );
        assert_eq!(st2, LexerState::Normal);

        let (spans, st3) = SyntaxHighlighter::tokenize_line(
            "fn foo<'a>(s: &'a str) /* real comment",
            "rust",
            LexerState::Normal,
        );
        assert_eq!(st3, LexerState::BlockComment(1));
        assert_eq!(
            spans.last().map(|s| s.token_type()),
            Some(TokenType::Comment)
        );
    }

    #[test]
    fn html_multiline_comments_carry_state_across_lines() {
        let (s0, st0) =
            SyntaxHighlighter::tokenize_line("<div><!-- open", "html", LexerState::Normal);
        assert_eq!(st0, LexerState::HtmlComment);
        assert_eq!(s0.last().map(|s| s.token_type()), Some(TokenType::Comment));

        let (s1, st1) = SyntaxHighlighter::tokenize_line("middle", "html", st0);
        assert_eq!(st1, LexerState::HtmlComment);
        assert_eq!(s1[0].token_type(), TokenType::Comment);

        let (s2, st2) = SyntaxHighlighter::tokenize_line("close --></div>", "html", st1);
        assert_eq!(st2, LexerState::Normal);
        let r2 = span_ranges(&s2);
        assert_eq!(r2[0].1, TokenType::Comment);
        assert_eq!(&"close --></div>"[r2[0].0.clone()], "close -->");
    }
}
