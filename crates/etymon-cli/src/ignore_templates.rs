//! Vendored `github/gitignore` templates used by `etymon ignore`.

/// One language template.
pub struct Template {
    /// Stable lowercase key.
    pub key: &'static str,
    /// Display name, used as the section header.
    pub title: &'static str,
    /// Other names accepted on the command line.
    pub aliases: &'static [&'static str],
    /// The template text.
    pub patterns: &'static str,
}

/// Every vendored template, sorted by key.
pub const TEMPLATES: &[Template] = &[
    Template {
        key: "agda",
        title: "Agda",
        aliases: &["agda"],
        patterns: include_str!("../templates/gitignore/Agda.gitignore"),
    },
    Template {
        key: "c",
        title: "C",
        aliases: &["c"],
        patterns: include_str!("../templates/gitignore/C.gitignore"),
    },
    Template {
        key: "cpp",
        title: "C++",
        aliases: &["c++", "cxx"],
        patterns: include_str!("../templates/gitignore/C++.gitignore"),
    },
    Template {
        key: "csharp",
        title: "VisualStudio",
        aliases: &["c#", "cs", "visualstudio"],
        patterns: include_str!("../templates/gitignore/VisualStudio.gitignore"),
    },
    Template {
        key: "dart",
        title: "Dart",
        aliases: &["dart"],
        patterns: include_str!("../templates/gitignore/Dart.gitignore"),
    },
    Template {
        key: "elixir",
        title: "Elixir",
        aliases: &["ex", "exs"],
        patterns: include_str!("../templates/gitignore/Elixir.gitignore"),
    },
    Template {
        key: "go",
        title: "Go",
        aliases: &["golang"],
        patterns: include_str!("../templates/gitignore/Go.gitignore"),
    },
    Template {
        key: "haskell",
        title: "Haskell",
        aliases: &["hs"],
        patterns: include_str!("../templates/gitignore/Haskell.gitignore"),
    },
    Template {
        key: "java",
        title: "Java",
        aliases: &["jvm"],
        patterns: include_str!("../templates/gitignore/Java.gitignore"),
    },
    Template {
        key: "julia",
        title: "Julia",
        aliases: &["jl"],
        patterns: include_str!("../templates/gitignore/Julia.gitignore"),
    },
    Template {
        key: "kotlin",
        title: "Kotlin",
        aliases: &["kt", "kts"],
        patterns: include_str!("../templates/gitignore/Kotlin.gitignore"),
    },
    Template {
        key: "lua",
        title: "Lua",
        aliases: &["lua"],
        patterns: include_str!("../templates/gitignore/Lua.gitignore"),
    },
    Template {
        key: "node",
        title: "Node",
        aliases: &["javascript", "js", "nodejs", "ts", "tsx", "typescript"],
        patterns: include_str!("../templates/gitignore/Node.gitignore"),
    },
    Template {
        key: "ocaml",
        title: "OCaml",
        aliases: &["ml", "mli", "ocaml-interface"],
        patterns: include_str!("../templates/gitignore/OCaml.gitignore"),
    },
    Template {
        key: "php",
        title: "Composer",
        aliases: &["composer"],
        patterns: include_str!("../templates/gitignore/Composer.gitignore"),
    },
    Template {
        key: "python",
        title: "Python",
        aliases: &["py"],
        patterns: include_str!("../templates/gitignore/Python.gitignore"),
    },
    Template {
        key: "ruby",
        title: "Ruby",
        aliases: &["rb"],
        patterns: include_str!("../templates/gitignore/Ruby.gitignore"),
    },
    Template {
        key: "rust",
        title: "Rust",
        aliases: &["rs"],
        patterns: include_str!("../templates/gitignore/Rust.gitignore"),
    },
    Template {
        key: "scala",
        title: "Scala",
        aliases: &["scala"],
        patterns: include_str!("../templates/gitignore/Scala.gitignore"),
    },
    Template {
        key: "swift",
        title: "Swift",
        aliases: &["swift"],
        patterns: include_str!("../templates/gitignore/Swift.gitignore"),
    },
    Template {
        key: "zig",
        title: "Zig",
        aliases: &["zig"],
        patterns: include_str!("../templates/gitignore/Zig.gitignore"),
    },
];

/// Finds a template by key, title or alias, ignoring ASCII case.
#[must_use]
pub fn find(name: &str) -> Option<&'static Template> {
    TEMPLATES.iter().find(|template| {
        template.key.eq_ignore_ascii_case(name)
            || template.title.eq_ignore_ascii_case(name)
            || template
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(name))
    })
}

/// Maps a semantic extractor language name to a template.
#[must_use]
pub fn for_language(language: &str) -> Option<&'static Template> {
    match language {
        "rust" => find("rust"),
        "python" => find("python"),
        "javascript" | "typescript" | "tsx" => find("node"),
        "go" => find("go"),
        "java" => find("java"),
        "c" => find("c"),
        "cpp" => find("cpp"),
        "csharp" => find("csharp"),
        "ruby" => find("ruby"),
        "php" => find("php"),
        "lua" => find("lua"),
        "swift" => find("swift"),
        "scala" => find("scala"),
        "zig" => find("zig"),
        "elixir" => find("elixir"),
        "haskell" => find("haskell"),
        "dart" => find("dart"),
        "kotlin" => find("kotlin"),
        "julia" => find("julia"),
        "ocaml" | "ocaml-interface" => find("ocaml"),
        "agda" => find("agda"),
        _ => None,
    }
}
