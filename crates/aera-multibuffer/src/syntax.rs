use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenType {
    Plain,
    Keyword,
    Type,
    Function,
    String,
    Number,
    Comment,
    Property,
    Operator,
    Punctuation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightSpan {
    pub range: Range<usize>,
    pub token_type: TokenType,
}

#[derive(Clone, Copy, Debug)]
pub struct SyntaxHighlighter;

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

    pub fn tokenize(line: &str, language: &'static str) -> Vec<HighlightSpan> {
        let mut spans = Vec::new();
        let bytes = line.as_bytes();
        let len = bytes.len();
        let mut i = 0;

        while i < len {
            let b = bytes[i];

            // Line comments: // or #
            if (b == b'/' && i + 1 < len && bytes[i + 1] == b'/')
                || (matches!(language, "python" | "shell" | "yaml" | "toml") && b == b'#')
            {
                spans.push(HighlightSpan {
                    range: i..len,
                    token_type: TokenType::Comment,
                });
                break;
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
                spans.push(HighlightSpan {
                    range: start..i,
                    token_type: TokenType::String,
                });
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
                spans.push(HighlightSpan {
                    range: start..i,
                    token_type: TokenType::Number,
                });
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
                let word = &line[start..i];
                let mut next_idx = i;
                while next_idx < len && bytes[next_idx].is_ascii_whitespace() {
                    next_idx += 1;
                }
                let next_b = if next_idx < len {
                    Some(bytes[next_idx])
                } else {
                    None
                };
                let token_type = Self::classify_word(word, language, next_b);
                spans.push(HighlightSpan {
                    range: start..i,
                    token_type,
                });
                continue;
            }

            // Operators
            if b"+-*/%=!<>|&^~?".contains(&b) {
                let start = i;
                i += 1;
                while i < len && b"+-*/%=!<>|&^~?".contains(&bytes[i]) {
                    i += 1;
                }
                spans.push(HighlightSpan {
                    range: start..i,
                    token_type: TokenType::Operator,
                });
                continue;
            }

            // Punctuation
            if b".,;:(){}[]".contains(&b) {
                spans.push(HighlightSpan {
                    range: i..(i + 1),
                    token_type: TokenType::Punctuation,
                });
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
            spans.push(HighlightSpan {
                range: start..i,
                token_type: TokenType::Plain,
            });
        }

        spans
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
