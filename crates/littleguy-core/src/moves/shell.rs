//! The commands of a shell script, as words.

/// One command of a script.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Command {
    /// The words, with no quotes, no redirections, and no words that only
    /// start another command, such as `sudo`.
    pub words: Vec<String>,
    /// Whether it reads the output of the command before it.
    pub piped: bool,
}

/// The words that start another command, or a part of one.
const PREFIXES: [&str; 14] = [
    "!", "{", "if", "then", "else", "elif", "do", "while", "until", "time", "sudo", "command",
    "nice", "env",
];

/// The shells that run the script after `-c`.
const SHELLS: [&str; 3] = ["bash", "sh", "zsh"];

/// The deepest `bash -c` in a `bash -c` that the reader follows.
const MOST_SHELLS: usize = 3;

/// The commands of `script`, in its order.
pub fn commands(script: &str) -> Vec<Command> {
    let mut found = Vec::new();
    collect(script, 0, &mut found);
    found
}

fn collect(script: &str, depth: usize, found: &mut Vec<Command>) {
    for command in Reader::new(script).read() {
        let command = bare(command);
        let shell = command
            .words
            .first()
            .is_some_and(|word| SHELLS.contains(&word.rsplit('/').next().unwrap_or(word)));
        let inner = command
            .words
            .iter()
            .skip_while(|word| !is_command_flag(word))
            .nth(1);
        match inner {
            Some(inner) if shell && depth < MOST_SHELLS => collect(inner, depth + 1, found),
            _ if command.words.is_empty() => {}
            _ => found.push(command),
        }
    }
}

/// Whether `word` is a group of short flags that ends in `c`, such as
/// `-lc`.
fn is_command_flag(word: &str) -> bool {
    word.starts_with('-') && !word.starts_with("--") && word.ends_with('c')
}

/// `command` with no words before the program that does the work.
fn bare(command: Command) -> Command {
    let Command { words, mut piped } = command;
    let mut at = 0;
    while let Some(word) = words.get(at) {
        match word.as_str() {
            "timeout" => {
                at += 1;
                while words.get(at).is_some_and(|word| word.starts_with('-')) {
                    at += 1;
                }
                // The time.
                at += 1;
            }
            // `xargs` gives its command the names of files, so a search
            // there reads files. Its own flags have too many shapes, so
            // the next search tool in the words is the command.
            "xargs" => {
                let next = words[at..]
                    .iter()
                    .position(|word| matches!(word.as_str(), "grep" | "egrep" | "fgrep" | "rg"));
                let Some(next) = next else { break };
                at += next;
                let mut words = words[at..].to_vec();
                // A path stands for the files that come through the pipe.
                words.push(String::from("."));
                piped = false;
                return Command { words, piped };
            }
            word if PREFIXES.contains(&word) || is_assignment(word) => at += 1,
            _ => break,
        }
    }
    Command {
        words: words.get(at..).unwrap_or_default().to_vec(),
        piped,
    }
}

/// Whether `word` sets a variable, such as `LANG=C`.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// Reads a script one character at a time.
struct Reader<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
    found: Vec<Command>,
    command: Command,
    /// The word so far. An empty pair of quotes is a word too.
    word: Option<String>,
    /// The next word belongs to a redirection.
    redirects: bool,
    /// The next word ends a here-document.
    here: bool,
    /// The ends of the here-documents that start at the next line.
    documents: Vec<String>,
}

impl<'a> Reader<'a> {
    fn new(script: &'a str) -> Self {
        Self {
            chars: script.chars().peekable(),
            found: Vec::new(),
            command: Command::default(),
            word: None,
            redirects: false,
            here: false,
            documents: Vec::new(),
        }
    }

    fn read(mut self) -> Vec<Command> {
        while let Some(c) = self.chars.next() {
            match c {
                '\'' => self.single_quotes(),
                '"' => self.double_quotes(),
                '\\' => match self.chars.next() {
                    // A backslash at the end of a line joins two lines.
                    Some('\n') | None => {}
                    Some(next) => self.push(next),
                },
                '#' if self.word.is_none() => while self.chars.next_if(|c| *c != '\n').is_some() {},
                '\n' => {
                    self.end_command(false);
                    self.skip_documents();
                }
                '|' => {
                    let or = self.chars.next_if_eq(&'|').is_some();
                    self.chars.next_if_eq(&'&');
                    self.end_command(!or);
                }
                ';' | '&' | '(' | ')' | '`' => self.end_command(false),
                '<' | '>' => self.redirection(c),
                c if c.is_whitespace() => self.end_word(),
                c => self.push(c),
            }
        }
        self.end_command(false);
        self.found
    }

    fn push(&mut self, c: char) {
        self.word.get_or_insert_default().push(c);
    }

    fn single_quotes(&mut self) {
        let word = self.word.get_or_insert_default();
        for c in self.chars.by_ref() {
            if c == '\'' {
                break;
            }
            word.push(c);
        }
    }

    fn double_quotes(&mut self) {
        let word = self.word.get_or_insert_default();
        while let Some(c) = self.chars.next() {
            match c {
                '"' => break,
                '\\' => match self.chars.next() {
                    Some(next @ ('"' | '\\' | '$' | '`')) => word.push(next),
                    Some('\n') | None => {}
                    // The backslash stays before each other character.
                    Some(next) => word.extend(['\\', next]),
                },
                c => word.push(c),
            }
        }
    }

    /// Reads the operator that starts with `first`. The next word is its
    /// file.
    fn redirection(&mut self, first: char) {
        // The number of a stream, such as the `2` of `2>`, is no word.
        if self
            .word
            .as_ref()
            .is_some_and(|word| word.chars().all(|c| c.is_ascii_digit()))
        {
            self.word = None;
        }
        self.end_word();
        // `<(` runs a command. The bracket then ends this one.
        if self.chars.peek() == Some(&'(') {
            return;
        }
        let mut operator = String::from(first);
        while let Some(c) = self.chars.next_if(|c| matches!(c, '<' | '>' | '&' | '|')) {
            operator.push(c);
        }
        if operator == "<<" {
            self.chars.next_if_eq(&'-');
            self.here = true;
        } else {
            self.redirects = true;
        }
    }

    fn end_word(&mut self) {
        let Some(word) = self.word.take() else {
            return;
        };
        if std::mem::take(&mut self.here) {
            self.documents.push(word);
        } else if !std::mem::take(&mut self.redirects) {
            self.command.words.push(word);
        }
    }

    /// Ends the command. `pipes` says that the next one reads its output.
    fn end_command(&mut self, pipes: bool) {
        self.end_word();
        self.redirects = false;
        self.here = false;
        let next = Command {
            words: Vec::new(),
            piped: pipes,
        };
        // A pipe at the end of a line goes on in the next line.
        if self.command.words.is_empty() && self.command.piped {
            return;
        }
        let ended = std::mem::replace(&mut self.command, next);
        if !ended.words.is_empty() {
            self.found.push(ended);
        }
    }

    /// Skips the text of each here-document that starts here.
    fn skip_documents(&mut self) {
        for end in std::mem::take(&mut self.documents) {
            loop {
                let mut line = String::new();
                let mut ended = true;
                for c in self.chars.by_ref() {
                    if c == '\n' {
                        ended = false;
                        break;
                    }
                    line.push(c);
                }
                if ended || line.trim() == end {
                    break;
                }
            }
        }
    }
}
