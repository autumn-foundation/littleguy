//! An empty variable counts as unset (ADR 0056, issue #164).
//!
//! clap reads `LG_DB=` as the value "". A path then fails with "a value
//! is required". A string such as `LG_BASE_URL` gets "". So before the
//! parse, `lg` clears the variable of each argument whose variable is
//! empty. The process environment does not change.
//!
//! A key route is not cleared: see [`KEY_ROUTES`].

use std::ffi::OsStr;

/// The variables that tell where a model key goes. zerg puts its relay
/// token in the key variable and its relay in the route. If an empty
/// route fell back to the default host, the token would go to the real
/// provider. So an empty route stays "", and [`key_route`] refuses it.
pub const KEY_ROUTES: [&str; 3] = ["LG_CLAUDE_ENDPOINT", "LG_BASE_URL", "LG_MODEL_RELAY"];

/// The value parser of a key route. It refuses an empty URL.
///
/// # Errors
///
/// Returns an error when `value` is empty.
pub fn key_route(value: &str) -> Result<String, String> {
    if value.is_empty() {
        return Err(String::from(
            "an empty URL sends the model key to the default host. Unset the variable, or give a URL",
        ));
    }
    Ok(value.to_owned())
}

/// Removes the variable from each argument of `command` and of its
/// subcommands when `empty` says that the variable is empty. A key route
/// keeps its variable.
///
/// Call it before the parse. At the parse, clap copies each global
/// argument, such as `--socket`, to the subcommands. So the copies also
/// have no variable.
pub fn unset_empty_vars(command: clap::Command, empty: &impl Fn(&OsStr) -> bool) -> clap::Command {
    command
        .mut_args(|arg| match arg.get_env() {
            Some(name) if empty(name) && !is_key_route(name) => arg.env(None),
            _ => arg,
        })
        .mut_subcommands(|sub| unset_empty_vars(sub, empty))
}

/// Parses the command line of `lg`. An empty variable counts as unset.
pub fn parse<P: clap::Parser>() -> P {
    let mut matches = unset_empty_vars(P::command(), &is_empty_in_process).get_matches();
    P::from_arg_matches_mut(&mut matches).unwrap_or_else(|error| {
        // Format the error with the command, as `Parser::parse` does.
        error.format(&mut P::command()).exit()
    })
}

/// True when `name` is one of [`KEY_ROUTES`].
fn is_key_route(name: &OsStr) -> bool {
    KEY_ROUTES.iter().any(|route| name == *route)
}

/// True when the process variable `name` is set and empty.
fn is_empty_in_process(name: &OsStr) -> bool {
    is_empty(std::env::var_os(name).as_deref())
}

/// True when `value` is set and empty. A value of spaces is not empty.
fn is_empty(value: Option<&OsStr>) -> bool {
    value.is_some_and(OsStr::is_empty)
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
    fn an_argument_drops_its_empty_variable() {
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
    fn a_variable_that_is_not_empty_stays() {
        let before = vars(&crate::Cli::command());
        let after = vars(&unset_empty_vars(crate::Cli::command(), &|_| false));
        assert_eq!(before, after);
        assert!(before.iter().any(|name| name == "LG_SOCKET"), "{before:?}");
    }

    /// A new argument with `env =` follows the rule with no edit here.
    /// Only the key routes keep their variables.
    #[test]
    fn the_rule_reaches_each_argument_of_each_subcommand() {
        assert_ne!(vars(&crate::Cli::command()), Vec::<String>::new());
        let command = unset_empty_vars(crate::Cli::command(), &|_| true);
        let left = vars(&command);
        assert!(!left.is_empty(), "the key routes stay");
        assert!(
            left.iter().all(|name| KEY_ROUTES.contains(&name.as_str())),
            "{left:?}"
        );
    }

    /// The rule reaches a subcommand of a subcommand.
    #[test]
    fn the_rule_reaches_a_nested_subcommand() {
        let command = clap::Command::new("a").subcommand(
            clap::Command::new("b").subcommand(
                clap::Command::new("c")
                    .arg(clap::Arg::new("deep").long("deep").env("LG_TEST_164_DEEP")),
            ),
        );
        assert_eq!(vars(&command), ["LG_TEST_164_DEEP"]);
        assert_eq!(
            vars(&unset_empty_vars(command, &|_| true)),
            Vec::<String>::new()
        );
    }

    /// An empty key route stays "", so its parser refuses it.
    #[test]
    fn an_empty_key_route_keeps_its_variable() {
        let command = unset_empty_vars(crate::Cli::command(), &|_| true);
        let serve = vars(serve(&command));
        for route in KEY_ROUTES {
            assert!(serve.iter().any(|name| name == route), "{route}: {serve:?}");
        }
    }

    #[test]
    fn a_key_route_refuses_an_empty_url() {
        assert!(key_route("").is_err());
        assert_eq!(
            key_route("http://127.0.0.1:9/v1"),
            Ok(String::from("http://127.0.0.1:9/v1"))
        );
    }

    /// At the parse, clap copies the global `--socket` to each subcommand.
    /// When `LG_SOCKET` is empty, the copy has no variable.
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
    fn only_a_set_and_empty_value_is_empty() {
        assert!(is_empty(Some(OsStr::new(""))));
        assert!(!is_empty(None));
        assert!(!is_empty(Some(OsStr::new(" "))));
        assert!(!is_empty(Some(OsStr::new("x"))));
        assert!(!is_empty_in_process(OsStr::new("LG_TEST_164_NEVER_SET")));
    }
}
