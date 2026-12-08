use std::ffi::OsString;
use std::path::PathBuf;

pub const MAX_THREADS: usize = 256;
pub const DEFAULT_MAX_THREADS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Overwrite {
    Force,
    NoClobber,
    Interactive,
}

pub struct Options {
    pub overwrite: Overwrite,
    pub update: bool,
    pub verbose: bool,
    pub json: bool,
    pub dry_run: bool,
    pub no_target_dir: bool,
    pub target_dir: Option<PathBuf>,
    pub threads: usize,
    pub sources: Vec<PathBuf>,
    pub dest: Option<PathBuf>,
}

pub enum Invocation {
    Help,
    Version,
    Run(Options),
}

pub fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(4)
        .min(DEFAULT_MAX_THREADS)
}

fn parse_threads(value: &str) -> Result<usize, String> {
    let threads = value
        .parse::<usize>()
        .map_err(|_| format!("invalid thread count: '{value}'"))?;
    if threads == 0 || threads > MAX_THREADS {
        return Err(format!("thread count must be between 1 and {MAX_THREADS}"));
    }
    Ok(threads)
}

fn take_value(
    inline: Option<&str>,
    iterator: &mut impl Iterator<Item = OsString>,
    flag: &str,
) -> Result<OsString, String> {
    match inline {
        Some(value) if !value.is_empty() => Ok(OsString::from(value)),
        _ => iterator
            .next()
            .ok_or_else(|| format!("option {flag} requires a value")),
    }
}

fn parse_long(
    option: &str,
    iterator: &mut impl Iterator<Item = OsString>,
    state: &mut ParseState,
) -> Result<Option<Invocation>, String> {
    let (name, inline_value) = match option.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (option, None),
    };

    match name {
        "force" => {
            state.overwrite = Overwrite::Force;
            Ok(None)
        }
        "no-clobber" => {
            state.overwrite = Overwrite::NoClobber;
            Ok(None)
        }
        "interactive" => {
            state.overwrite = Overwrite::Interactive;
            Ok(None)
        }
        "update" => {
            state.update = true;
            Ok(None)
        }
        "verbose" => {
            state.verbose = true;
            Ok(None)
        }
        "json" => {
            state.json = true;
            Ok(None)
        }
        "dry-run" => {
            state.dry_run = true;
            Ok(None)
        }
        "no-target-directory" => {
            state.no_target_dir = true;
            Ok(None)
        }
        "target-directory" => {
            let value = take_value(inline_value, iterator, "--target-directory")?;
            state.target_dir = Some(PathBuf::from(value));
            Ok(None)
        }
        "threads" => {
            let value = take_value(inline_value, iterator, "--threads")?;
            let value = value
                .to_str()
                .ok_or_else(|| "--threads requires a numeric value".to_string())?;
            state.threads = Some(parse_threads(value)?);
            Ok(None)
        }
        "help" => Ok(Some(Invocation::Help)),
        "version" => Ok(Some(Invocation::Version)),
        other => Err(format!("unknown option: '--{other}'")),
    }
}

fn parse_short(
    cluster: &str,
    iterator: &mut impl Iterator<Item = OsString>,
    state: &mut ParseState,
) -> Result<Option<Invocation>, String> {
    let chars: Vec<char> = cluster.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let flag = chars[index];
        match flag {
            'f' => state.overwrite = Overwrite::Force,
            'n' => state.overwrite = Overwrite::NoClobber,
            'i' => state.overwrite = Overwrite::Interactive,
            'u' => state.update = true,
            'v' => state.verbose = true,
            'T' => state.no_target_dir = true,
            'h' => return Ok(Some(Invocation::Help)),
            'V' => return Ok(Some(Invocation::Version)),
            't' | 'j' => {
                let inline: String = chars[index + 1..].iter().collect();
                let inline = (!inline.is_empty()).then_some(inline.as_str());
                let name = if flag == 't' {
                    "--target-directory"
                } else {
                    "--threads"
                };
                let value = take_value(inline, iterator, name)?;
                if flag == 't' {
                    state.target_dir = Some(PathBuf::from(value));
                } else {
                    let value = value
                        .to_str()
                        .ok_or_else(|| "--threads requires a numeric value".to_string())?;
                    state.threads = Some(parse_threads(value)?);
                }
                return Ok(None);
            }
            other => return Err(format!("unknown option: '-{other}'")),
        }
        index += 1;
    }
    Ok(None)
}

struct ParseState {
    overwrite: Overwrite,
    update: bool,
    verbose: bool,
    json: bool,
    dry_run: bool,
    no_target_dir: bool,
    target_dir: Option<PathBuf>,
    threads: Option<usize>,
}

pub fn parse(arguments: impl Iterator<Item = OsString>) -> Result<Invocation, String> {
    let mut iterator = arguments.peekable();
    let mut state = ParseState {
        overwrite: Overwrite::Force,
        update: false,
        verbose: false,
        json: false,
        dry_run: false,
        no_target_dir: false,
        target_dir: None,
        threads: None,
    };
    let mut operands: Vec<PathBuf> = Vec::new();
    let mut options_ended = false;

    while let Some(argument) = iterator.next() {
        if options_ended {
            operands.push(PathBuf::from(argument));
            continue;
        }

        let text = argument.to_string_lossy();
        if text == "--" {
            options_ended = true;
            continue;
        }
        if let Some(long) = text.strip_prefix("--") {
            if let Some(invocation) = parse_long(long, &mut iterator, &mut state)? {
                return Ok(invocation);
            }
            continue;
        }
        if text.starts_with('-') && text.len() > 1 {
            if let Some(invocation) = parse_short(&text[1..], &mut iterator, &mut state)? {
                return Ok(invocation);
            }
            continue;
        }
        operands.push(PathBuf::from(argument));
    }

    if state.target_dir.is_some() && state.no_target_dir {
        return Err(
            "cannot combine --target-directory (-t) and --no-target-directory (-T)".to_string(),
        );
    }

    if operands.is_empty() {
        return Err("missing file operand".to_string());
    }

    let (sources, dest) = match state.target_dir.clone() {
        Some(_) => (operands, None),
        None => {
            if operands.len() < 2 {
                return Err(format!(
                    "missing destination file operand after '{}'",
                    operands[0].display()
                ));
            }
            let dest = operands.pop().unwrap();
            (operands, Some(dest))
        }
    };

    Ok(Invocation::Run(Options {
        overwrite: state.overwrite,
        update: state.update,
        verbose: state.verbose,
        json: state.json,
        dry_run: state.dry_run,
        no_target_dir: state.no_target_dir,
        target_dir: state.target_dir,
        threads: state.threads.unwrap_or_else(default_threads),
        sources,
        dest,
    }))
}

pub fn help() -> &'static str {
    "Usage: fmv [OPTION]... SOURCE... DEST
   or: fmv [OPTION]... -t DIRECTORY SOURCE...

Move or rename files and directories.

  -f, --force                 do not prompt before overwriting (default)
  -i, --interactive           prompt before overwriting
  -n, --no-clobber            do not overwrite an existing file
  -u, --update                move only when SOURCE is newer than DEST
  -v, --verbose               explain what is being done
      --json                  emit machine-readable JSON events
      --dry-run               show what would happen without changing anything
  -t, --target-directory=DIR  move all SOURCE arguments into DIR
  -T, --no-target-directory   treat DEST as a normal file
  -j, --threads=N             worker threads (default: available CPUs, max 8)
  -h, --help                  display this help and exit
  -V, --version               output version information and exit
"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_args(args: &[&str]) -> Result<Invocation, String> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn parses_two_operands() {
        let invocation = parse_args(&["a", "b"]).unwrap();
        let Invocation::Run(options) = invocation else {
            panic!("expected run invocation");
        };
        assert_eq!(options.sources, vec![PathBuf::from("a")]);
        assert_eq!(options.dest, Some(PathBuf::from("b")));
    }

    #[test]
    fn parses_target_directory() {
        let invocation = parse_args(&["-t", "dst", "a", "b"]).unwrap();
        let Invocation::Run(options) = invocation else {
            panic!("expected run invocation");
        };
        assert_eq!(options.target_dir, Some(PathBuf::from("dst")));
        assert_eq!(
            options.sources,
            vec![PathBuf::from("a"), PathBuf::from("b")]
        );
        assert!(options.dest.is_none());
    }

    #[test]
    fn parses_combined_short_options() {
        let invocation = parse_args(&["-nv", "-j4", "a", "b"]).unwrap();
        let Invocation::Run(options) = invocation else {
            panic!("expected run invocation");
        };
        assert_eq!(options.overwrite, Overwrite::NoClobber);
        assert!(options.verbose);
        assert_eq!(options.threads, 4);
    }

    #[test]
    fn parses_inline_long_values() {
        let invocation = parse_args(&["--threads=3", "--target-directory=dst", "a"]).unwrap();
        let Invocation::Run(options) = invocation else {
            panic!("expected run invocation");
        };
        assert_eq!(options.threads, 3);
        assert_eq!(options.target_dir, Some(PathBuf::from("dst")));
    }

    #[test]
    fn stops_option_parsing_at_double_dash() {
        let invocation = parse_args(&["--", "-n", "b"]).unwrap();
        let Invocation::Run(options) = invocation else {
            panic!("expected run invocation");
        };
        assert_eq!(options.overwrite, Overwrite::Force);
        assert_eq!(options.sources, vec![PathBuf::from("-n")]);
        assert_eq!(options.dest, Some(PathBuf::from("b")));
    }

    #[test]
    fn rejects_missing_destination() {
        assert!(parse_args(&["a"]).is_err());
        assert!(parse_args(&[]).is_err());
    }

    #[test]
    fn rejects_zero_threads() {
        assert!(parse_args(&["-j0", "a", "b"]).is_err());
        assert!(parse_args(&["--threads=999", "a", "b"]).is_err());
    }

    #[test]
    fn accepts_help_and_version() {
        assert!(matches!(parse_args(&["--help"]).unwrap(), Invocation::Help));
        assert!(matches!(parse_args(&["-V"]).unwrap(), Invocation::Version));
    }

    #[test]
    fn parses_json_and_dry_run() {
        let Invocation::Run(options) = parse_args(&["--json", "--dry-run", "a", "b"]).unwrap()
        else {
            panic!("expected run invocation");
        };
        assert!(options.json);
        assert!(options.dry_run);
    }

    #[test]
    fn rejects_target_directory_with_no_target_directory() {
        let Err(error) = parse_args(&["-t", "dst", "-T", "a"]) else {
            panic!("expected parse error");
        };
        assert!(error.contains("cannot combine"));
        assert!(parse_args(&["-T", "-t", "dst", "a"]).is_err());
    }

    #[test]
    fn last_overwrite_flag_wins() {
        let Invocation::Run(options) = parse_args(&["-n", "-f", "a", "b"]).unwrap() else {
            panic!("expected run invocation");
        };
        assert_eq!(options.overwrite, Overwrite::Force);

        let Invocation::Run(options) = parse_args(&["-f", "-n", "a", "b"]).unwrap() else {
            panic!("expected run invocation");
        };
        assert_eq!(options.overwrite, Overwrite::NoClobber);

        let Invocation::Run(options) = parse_args(&["-n", "-i", "a", "b"]).unwrap() else {
            panic!("expected run invocation");
        };
        assert_eq!(options.overwrite, Overwrite::Interactive);

        let Invocation::Run(options) = parse_args(&["-i", "-f", "a", "b"]).unwrap() else {
            panic!("expected run invocation");
        };
        assert_eq!(options.overwrite, Overwrite::Force);

        let Invocation::Run(options) = parse_args(&["--no-clobber", "--force", "a", "b"]).unwrap()
        else {
            panic!("expected run invocation");
        };
        assert_eq!(options.overwrite, Overwrite::Force);

        let Invocation::Run(options) = parse_args(&["--force", "--interactive", "a", "b"]).unwrap()
        else {
            panic!("expected run invocation");
        };
        assert_eq!(options.overwrite, Overwrite::Interactive);
    }

    #[test]
    fn parses_update() {
        let Invocation::Run(options) = parse_args(&["-u", "a", "b"]).unwrap() else {
            panic!("expected run invocation");
        };
        assert!(options.update);

        let Invocation::Run(options) = parse_args(&["--update", "a", "b"]).unwrap() else {
            panic!("expected run invocation");
        };
        assert!(options.update);
    }
}
