//! An empty variable counts as unset (ADR 0056, issue #164).
//!
//! clap reads `LG_DB=` as the value "". A path then fails with "a value
//! is required", and a string such as `LG_BASE_URL` gets "". So the parse
//! removes the variable of each argument whose variable is empty.

use std::ffi::OsStr;

/// Removes the variable from each argument of `command` and of its
/// subcommands when `empty` says that the variable is empty.
///
/// Call it before the parse. clap copies a global argument, such as
/// `--socket`, to the subcommands at the parse, so the copy has no
/// variable too.
pub fn unset_empty_vars(command: clap::Command, empty: &impl Fn(&OsStr) -> bool) -> clap::Command {
    command
        .mut_args(|arg| match arg.get_env() {
            Some(name) if empty(name) => arg.env(None),
            _ => arg,
        })
        .mut_subcommands(|sub| unset_empty_vars(sub, empty))
}

/// Parses the command line of `lg`. An empty variable counts as unset.
pub fn parse<P: clap::Parser>() -> P {
    let mut matches = unset_empty_vars(P::command(), &is_empty_in_process).get_matches();
    P::from_arg_matches_mut(&mut matches).unwrap_or_else(|error| {
        // clap formats an error with the command, as `Parser::parse` does.
        error.format(&mut P::command()).exit()
    })
}

/// True when the process variable `name` is set and empty.
fn is_empty_in_process(name: &OsStr) -> bool {
    std::env::var_os(name).is_some_and(|value| value.is_empty())
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    /// The names of the variables that the arguments of `command` and of
    /// its subcommands read.
    fn vars(command: &clap::Command) -> Vec<String> {
        let mut names: Vec<String> = command
            .get_arguments()
            .filter_map(clap::Arg::get_env)
            .map(|name| name.to_string_lossy().into_owned())
            .collect();
        for sub in command.get_subcommands() {
            names.extend(vars(sub));
        }
        names
    }

    fn serve(command: &clap::Command) -> &clap::Command {
        command
            .find_subcommand("serve")
            .expect("lg has a serve command")
    }

    #[test]
    fn an_empty_variable_leaves_its_argument() {
        let command = unset_empty_vars(crate::Cli::command(), &|name| {
            name == "LG_CONFIG" || name == "LG_SOCKET"
        });
        let serve = vars(serve(&command));
        assert!(!serve.iter().any(|name| name == "LG_CONFIG"), "{serve:?}");
        assert!(serve.iter().any(|name| name == "LG_DB"), "{serve:?}");
        let root = vars(&command);
        assert!(!root.iter().any(|name| name == "LG_SOCKET"), "{root:?}");
    }

    #[test]
    fn a_set_variable_stays() {
        let before = vars(&crate::Cli::command());
        let after = vars(&unset_empty_vars(crate::Cli::command(), &|_| false));
        assert_eq!(before, after);
        assert!(before.iter().any(|name| name == "LG_SOCKET"), "{before:?}");
    }

    /// A new argument with `env =` follows the rule with no edit here.
    #[test]
    fn the_rule_reaches_each_argument_of_each_subcommand() {
        assert_ne!(vars(&crate::Cli::command()), Vec::<String>::new());
        let command = unset_empty_vars(crate::Cli::command(), &|_| true);
        assert_eq!(vars(&command), Vec::<String>::new());
    }

    /// The global `--socket` reaches a subcommand at the parse, with no
    /// variable when its variable is empty.
    #[test]
    fn a_global_argument_has_no_variable_in_a_subcommand() {
        let mut command = unset_empty_vars(crate::Cli::command(), &|name| name == "LG_SOCKET");
        command.build();
        let socket = serve(&command)
            .get_arguments()
            .find(|arg| arg.get_id() == "socket")
            .expect("serve has the global socket");
        assert_eq!(socket.get_env(), None);
    }

    #[test]
    fn only_a_set_and_empty_variable_is_empty() {
        assert!(!is_empty_in_process(OsStr::new(
            "LG_TEST_ISSUE_164_NEVER_SET"
        )));
        assert!(!is_empty_in_process(OsStr::new("PATH")));
    }
}
