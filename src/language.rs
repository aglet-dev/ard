//! The languages of `ard outline`: file extensions, grammars and queries.
//!
//! Markdown has no grammar here; see `markdown.rs`. A query in `queries/` names
//! what to list. Its captures are explained in `syntax.rs`.

use std::path::Path;

use crate::model::{Error, ErrorCode};
use crate::resume::{command_line, read_args};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Rust,
    Python,
    TypeScript,
    Tsx,
    JavaScript,
    Go,
    C,
    Cpp,
    Java,
    CSharp,
    Ruby,
    Kotlin,
    Swift,
    Shell,
    Json,
    Yaml,
    Toml,
    Markdown,
    /// Markdown with components, `.mdx`.
    Mdx,
}

impl Language {
    pub const ALL: [Self; 19] = [
        Self::Rust,
        Self::Python,
        Self::TypeScript,
        Self::Tsx,
        Self::JavaScript,
        Self::Go,
        Self::C,
        Self::Cpp,
        Self::Java,
        Self::CSharp,
        Self::Ruby,
        Self::Kotlin,
        Self::Swift,
        Self::Shell,
        Self::Json,
        Self::Yaml,
        Self::Toml,
        Self::Markdown,
        Self::Mdx,
    ];

    /// Judges by the extension alone. A `.h` file counts as C here; see
    /// `refine`.
    pub fn of(path: &Path) -> Option<Self> {
        // Lock files with names of their own, and files without an extension. Of
        // `HEAD:Cargo.lock`, the name comes after the revision.
        match path.file_name()?.to_str()?.rsplit(':').next()? {
            "Cargo.lock" | "poetry.lock" | "uv.lock" | "pdm.lock" | "Pipfile" => {
                return Some(Self::Toml);
            }
            "composer.lock" | "Pipfile.lock" | "deno.lock" | "flake.lock" => {
                return Some(Self::Json);
            }
            ".bashrc" | ".bash_profile" | ".bash_aliases" | ".profile" | ".zshrc" | ".zshenv"
            | ".zprofile" => return Some(Self::Shell),
            _ => {}
        }
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match extension.as_str() {
            "rs" => Self::Rust,
            "py" | "pyi" | "pyw" => Self::Python,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            "js" | "jsx" | "mjs" | "cjs" => Self::JavaScript,
            "go" => Self::Go,
            "c" | "h" => Self::C,
            "cc" | "cpp" | "cxx" | "c++" | "hh" | "hpp" | "hxx" | "h++" | "ipp" | "tpp" | "tcc"
            | "inl" => Self::Cpp,
            "java" => Self::Java,
            "cs" => Self::CSharp,
            "rb" | "rake" | "gemspec" | "ru" => Self::Ruby,
            "kt" | "kts" => Self::Kotlin,
            "swift" => Self::Swift,
            "sh" | "bash" | "zsh" | "ksh" => Self::Shell,
            "json" | "jsonc" | "json5" | "jsonl" | "ndjson" | "geojson" | "webmanifest" => {
                Self::Json
            }
            "yaml" | "yml" => Self::Yaml,
            "toml" => Self::Toml,
            // `.mdc` holds the rules of Cursor.
            "md" | "markdown" | "mdown" | "mkd" | "mdc" => Self::Markdown,
            "mdx" => Self::Mdx,
            _ => return None,
        })
    }

    /// The language of a script that starts with this line, such as
    /// `#!/usr/bin/env bash`.
    pub fn of_script(line: &str) -> Option<Self> {
        let mut words = line.strip_prefix("#!")?.split_whitespace();
        let name = |word: &str| word.rsplit('/').next().unwrap_or_default().to_owned();
        let mut program = name(words.next()?);
        if program == "env" {
            program = name(words.find(|word| !word.starts_with('-'))?);
        }
        let program = program.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
        Some(match program {
            "sh" | "bash" | "dash" | "ksh" | "zsh" => Self::Shell,
            "python" => Self::Python,
            "ruby" => Self::Ruby,
            "node" => Self::JavaScript,
            _ => return None,
        })
    }

    /// Like `of`, for this build and with an error to show.
    pub fn supported(path: &Path) -> Result<Self, Error> {
        Self::of(path)
            .filter(|language| language.is_included())
            .ok_or_else(|| Self::not_supported(path))
    }

    /// Like `supported`, for what needs functions, types or sections.
    pub fn with_symbols(path: &Path) -> Result<Self, Error> {
        Self::supported(path).and_then(|language| {
            let is_fine = !language.is_data();
            is_fine
                .then_some(language)
                .ok_or_else(|| Self::not_supported(path))
        })
    }

    fn not_supported(path: &Path) -> Error {
        let language = Self::of(path).filter(|language| !language.is_data());
        let what = match (language, path.extension()) {
            (Some(language), _) => format!("this build does not support {}", language.name()),
            (None, Some(extension)) => {
                format!("'.{}' files are not supported", extension.display())
            }
            (None, None) => "files without an extension are not supported".to_owned(),
        };
        let instead = command_line(&read_args(path));
        let instead = instead.map_or(String::new(), |command| format!("; use '{command}'"));
        Error::new(ErrorCode::UnsupportedLanguage, what + &instead)
    }

    /// Tells C++ headers called `.h` from C by the declarations C lacks.
    pub fn refine(self, path: &Path, text: &str) -> Self {
        let is_header = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("h"));
        let marks = [
            "class ",
            "namespace ",
            "namespace{",
            "template ",
            "template<",
            "using ",
            "public:",
            "protected:",
            "private:",
            "constexpr ",
        ];
        let is_cpp = |line: &str| marks.iter().any(|mark| line.starts_with(mark));
        if is_header
            && Self::Cpp.definition().is_some()
            && text.lines().any(|line| is_cpp(line.trim_start()))
        {
            Self::Cpp
        } else {
            self
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::JavaScript => "javascript",
            Self::Go => "go",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Java => "java",
            Self::CSharp => "csharp",
            Self::Ruby => "ruby",
            Self::Kotlin => "kotlin",
            Self::Swift => "swift",
            Self::Shell => "shell",
            Self::Json => "json",
            Self::Yaml => "yaml",
            Self::Toml => "toml",
            Self::Markdown => "markdown",
            Self::Mdx => "mdx",
        }
    }

    pub fn is_markdown(self) -> bool {
        matches!(self, Self::Markdown | Self::Mdx)
    }

    /// Whether such files define functions and types. In directories, these come
    /// before others that have an outline as well.
    pub fn is_code(self) -> bool {
        !self.is_markdown() && !self.is_data()
    }

    /// Whether such files hold keys and values. They have an outline, but
    /// nothing that is looked for by name in a directory, or that a change can
    /// be summed up by.
    pub fn is_data(self) -> bool {
        matches!(self, Self::Json | Self::Yaml | Self::Toml)
    }

    /// What the parts of a file are called.
    pub fn noun(self) -> &'static str {
        if self.is_markdown() {
            "section"
        } else if self.is_data() {
            "part"
        } else {
            "symbol"
        }
    }

    /// Whether the feature of the language is on.
    pub fn is_included(self) -> bool {
        match self {
            Self::Markdown | Self::Mdx => cfg!(feature = "markdown"),
            Self::Json | Self::Yaml | Self::Toml => true,
            _ => self.definition().is_some(),
        }
    }

    /// Grammar and query, or `None` if the feature of the language is off, and
    /// for Markdown, which is not parsed with Tree-sitter.
    pub fn definition(self) -> Option<(tree_sitter::Language, &'static str)> {
        macro_rules! definition {
            ($feature:literal, $grammar:expr, $query:literal) => {{
                #[cfg(feature = $feature)]
                let definition = Some((
                    $grammar.into(),
                    include_str!(concat!("../queries/", $query, ".scm")),
                ));
                #[cfg(not(feature = $feature))]
                let definition = None;
                definition
            }};
        }
        match self {
            Self::Rust => definition!("rust", tree_sitter_rust::LANGUAGE, "rust"),
            Self::Python => definition!("python", tree_sitter_python::LANGUAGE, "python"),
            Self::TypeScript => definition!(
                "typescript",
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
                "typescript"
            ),
            Self::Tsx => definition!(
                "typescript",
                tree_sitter_typescript::LANGUAGE_TSX,
                "typescript"
            ),
            Self::JavaScript => {
                definition!("javascript", tree_sitter_javascript::LANGUAGE, "javascript")
            }
            Self::Go => definition!("go", tree_sitter_go::LANGUAGE, "go"),
            Self::C => definition!("c", tree_sitter_c::LANGUAGE, "c"),
            Self::Cpp => definition!("cpp", tree_sitter_cpp::LANGUAGE, "cpp"),
            Self::Java => definition!("java", tree_sitter_java::LANGUAGE, "java"),
            Self::CSharp => definition!("csharp", tree_sitter_c_sharp::LANGUAGE, "csharp"),
            Self::Ruby => definition!("ruby", tree_sitter_ruby::LANGUAGE, "ruby"),
            Self::Kotlin => definition!("kotlin", tree_sitter_kotlin::LANGUAGE, "kotlin"),
            Self::Swift => definition!("swift", tree_sitter_swift::LANGUAGE, "swift"),
            Self::Shell => definition!("shell", tree_sitter_bash::LANGUAGE, "shell"),
            Self::Json | Self::Yaml | Self::Toml => None,
            Self::Markdown | Self::Mdx => None,
        }
    }

    /// Whether every comment directly above a symbol documents it. The other
    /// languages have a syntax of their own for such comments.
    pub fn plain_comments_document(self) -> bool {
        matches!(
            self,
            Self::Python | Self::Go | Self::C | Self::Cpp | Self::Ruby | Self::Shell
        )
    }
}
