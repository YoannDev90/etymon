//! What a shell needs to complete a symbol name.
//!
//! `clap_complete` completes commands, flags and files, because those are the
//! things it can see. A symbol name lives in the semantic index, so the shell has
//! to call back into the binary: `etymon names --prefix` is that call.

use clap_complete::Shell;

/// The block appended to a generated script, for the shells that can take one.
pub fn symbols(shell: Shell) -> &'static str {
    match shell {
        Shell::Bash => BASH,
        Shell::Zsh => ZSH,
        Shell::Fish => FISH,
        // A comment is valid in every shell, so an unhandled one still gets a
        // script that runs and says where the recipe is.
        _ => OTHER,
    }
}

const BASH: &str = r#"
# etymon: complete symbol names for the commands that take one.
_etymon_symbols() {
    local cur="${COMP_WORDS[COMP_CWORD]}"
    local names
    names=$(command etymon names --prefix "$cur" 2>/dev/null)
    if [ -n "$names" ]; then
        COMPREPLY=($(compgen -W "$names" -- "$cur"))
        return 0
    fi
    return 1
}

_etymon_with_symbols() {
    case "${COMP_WORDS[1]}" in
        context|risk|history|origin|callers|impact)
            if [ "$COMP_CWORD" -eq 2 ] && _etymon_symbols; then
                return 0
            fi
            ;;
    esac
    _etymon
}

complete -F _etymon_with_symbols -o nosort -o bashdefault -o default etymon
"#;

const OTHER: &str = "\n# etymon: symbol completion for this shell is a recipe in docs/CLI.md;\n# the query it calls is `etymon names --prefix <text>`.\n";

const ZSH: &str = r#"
# etymon: complete symbol names for the commands that take one.
_etymon_symbols() {
    local cur="${words[CURRENT]}"
    local -a names
    names=(${(f)"$(command etymon names --prefix "$cur" 2>/dev/null)"})
    if (( ${#names} )); then
        compadd -a names
        return 0
    fi
    return 1
}

_etymon_with_symbols() {
    if (( CURRENT == 2 )); then
        case "${words[2]}" in
            context|risk|history|origin|callers|impact)
                _etymon_symbols && return 0
                ;;
        esac
    fi
    _etymon "$@"
}

compdef _etymon_with_symbols etymon
"#;

const FISH: &str = r#"
# etymon: complete symbol names for the commands that take one.
for cmd in context risk history origin callers impact
    complete -c etymon -n "__fish_seen_subcommand_from $cmd" -a "(command etymon names --prefix (commandline -ct) 2>/dev/null)"
end
"#;
