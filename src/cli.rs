use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

pub const MAX_THREADS: usize = 256;
pub const DEFAULT_MAX_THREADS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Overwrite {
    Force,
    NoClobber,
    Interactive,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BackupControl {
    None,
    Simple,
    Existing,
    Numbered,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BackupOptions {
    pub control: BackupControl,
    pub suffix: OsString,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Preserve {
    pub mode: bool,
    pub ownership: bool,
    pub timestamps: bool,
    pub links: bool,
    pub xattrs: bool,
    pub context: bool,
}

impl Preserve {
    pub const fn all() -> Self {
        Self {
            mode: true,
            ownership: true,
            timestamps: true,
            links: true,
            xattrs: true,
            context: true,
        }
    }

    pub const fn none() -> Self {
        Self {
            mode: false,
            ownership: false,
            timestamps: false,
            links: false,
            xattrs: false,
            context: false,
        }
    }

    fn add(&mut self, attribute: &str) -> bool {
        match attribute {
            "mode" => self.mode = true,
            "ownership" => self.ownership = true,
            "timestamps" => self.timestamps = true,
            "links" => self.links = true,
            "xattr" => self.xattrs = true,
            "context" => self.context = true,
            "all" => *self = Self::all(),
            _ => return false,
        }
        true
    }
}

pub struct Options {
    pub overwrite: Overwrite,
    pub update: bool,
    pub backup: Option<BackupOptions>,
    pub preserve: Preserve,
    pub verbose: bool,
    pub json: bool,
    pub dry_run: bool,
    pub no_target_dir: bool,
    pub target_dir: Option<PathBuf>,
    pub threads: usize,
    pub sources: Vec<PathBuf>,
    pub dest: Option<PathBuf>,
}

#[derive(Clone, Copy)]
pub enum CompletionShell {
    Bash,
    Zsh,
    Fish,
}

pub enum Invocation {
    Help,
    Version,
    Completions(CompletionShell),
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

fn parse_backup_control(value: &str) -> Result<BackupControl, String> {
    match value {
        "none" | "off" => Ok(BackupControl::None),
        "simple" | "never" => Ok(BackupControl::Simple),
        "existing" | "nil" => Ok(BackupControl::Existing),
        "numbered" | "t" => Ok(BackupControl::Numbered),
        other => Err(format!("invalid argument '{other}' for 'backup type'")),
    }
}

fn parse_preserve(value: &str) -> Result<Preserve, String> {
    if value.is_empty() {
        return Err("--preserve requires a non-empty attribute list".to_string());
    }
    let mut preserve = Preserve::none();
    for attribute in value.split(',') {
        if !preserve.add(attribute) {
            return Err(format!("invalid attribute '{attribute}'"));
        }
    }
    Ok(preserve)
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
        "backup" => {
            state.backup_requested = true;
            state.backup_control = match inline_value {
                Some(value) => Some(parse_backup_control(value)?),
                None => None,
            };
            Ok(None)
        }
        "suffix" => {
            let value = match inline_value {
                Some(value) => OsString::from(value),
                None => iterator
                    .next()
                    .ok_or_else(|| "option --suffix requires a value".to_string())?,
            };
            state.suffix = Some(value);
            Ok(None)
        }
        "preserve" => {
            state.preserve = match inline_value {
                Some(value) => parse_preserve(value)?,
                None => Preserve::all(),
            };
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
        "generate-completions" => {
            let value = take_value(inline_value, iterator, "--generate-completions")?;
            let value = value
                .to_str()
                .ok_or_else(|| "--generate-completions requires bash, zsh, or fish".to_string())?;
            let shell = match value {
                "bash" => CompletionShell::Bash,
                "zsh" => CompletionShell::Zsh,
                "fish" => CompletionShell::Fish,
                other => {
                    return Err(format!(
                        "unsupported shell '{other}': expected bash, zsh, or fish"
                    ));
                }
            };
            Ok(Some(Invocation::Completions(shell)))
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
            'b' => {
                state.backup_requested = true;
                state.backup_control = None;
            }
            'v' => state.verbose = true,
            'T' => state.no_target_dir = true,
            'h' => return Ok(Some(Invocation::Help)),
            'V' => return Ok(Some(Invocation::Version)),
            't' | 'j' | 'S' => {
                let inline: String = chars[index + 1..].iter().collect();
                let inline = (!inline.is_empty()).then_some(inline.as_str());
                let name = match flag {
                    't' => "--target-directory",
                    'j' => "--threads",
                    _ => "--suffix",
                };
                let value = take_value(inline, iterator, name)?;
                if flag == 't' {
                    state.target_dir = Some(PathBuf::from(value));
                } else if flag == 'S' {
                    state.suffix = Some(value);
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
    backup_requested: bool,
    backup_control: Option<BackupControl>,
    suffix: Option<OsString>,
    preserve: Preserve,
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
        backup_requested: false,
        backup_control: None,
        suffix: None,
        preserve: Preserve::all(),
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

    if state.backup_requested && state.overwrite == Overwrite::NoClobber {
        return Err("cannot combine --backup with --no-clobber (-n)".to_string());
    }

    let backup = if state.backup_requested {
        let control = match state.backup_control {
            Some(control) => control,
            None => match std::env::var_os("VERSION_CONTROL") {
                Some(value) => {
                    let value = value
                        .to_str()
                        .ok_or_else(|| "invalid VERSION_CONTROL value".to_string())?;
                    parse_backup_control(value)?
                }
                None => BackupControl::Existing,
            },
        };
        match control {
            BackupControl::None => None,
            control => {
                let mut suffix = state
                    .suffix
                    .or_else(|| std::env::var_os("SIMPLE_BACKUP_SUFFIX"))
                    .unwrap_or_else(|| OsStr::from_bytes(b"~").to_os_string());
                if suffix.is_empty() {
                    suffix = OsStr::from_bytes(b"~").to_os_string();
                }
                Some(BackupOptions { control, suffix })
            }
        }
    } else {
        None
    };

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
        backup,
        preserve: state.preserve,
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
  -b, --backup[=CONTROL]      make a backup of each existing destination file
  -S, --suffix=SUFFIX         override the usual backup suffix
      --preserve[=ATTR_LIST]  preserve attributes on cross-filesystem copies
  -v, --verbose               explain what is being done
      --json                  emit machine-readable JSON events
      --dry-run               show what would happen without changing anything
  -t, --target-directory=DIR  move all SOURCE arguments into DIR
  -T, --no-target-directory   treat DEST as a normal file
  -j, --threads=N             worker threads (default: available CPUs, max 8)
      --generate-completions=SHELL
                              print shell completions (bash, zsh, fish)
  -h, --help                  display this help and exit
  -V, --version               output version information and exit
"
}

pub fn completions(shell: CompletionShell) -> &'static str {
    match shell {
        CompletionShell::Bash => BASH_COMPLETIONS,
        CompletionShell::Zsh => ZSH_COMPLETIONS,
        CompletionShell::Fish => FISH_COMPLETIONS,
    }
}

const BASH_COMPLETIONS: &str = r#"_fmv() {
    local cur prev
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"

    case "$prev" in
        -t|--target-directory)
            COMPREPLY=( $(compgen -d -- "$cur") )
            return 0
            ;;
        -j|--threads|-S|--suffix|--generate-completions|--preserve)
            return 0
            ;;
        -b|--backup)
            COMPREPLY=( $(compgen -W "none off simple never existing nil numbered t" -- "$cur") )
            return 0
            ;;
    esac

    if [[ "$cur" == -* ]]; then
        COMPREPLY=( $(compgen -W "-f --force -i --interactive -n --no-clobber -u --update -b --backup -S --suffix --preserve -v --verbose --json --dry-run -t --target-directory -T --no-target-directory -j --threads --generate-completions -h --help -V --version" -- "$cur") )
        return 0
    fi

    COMPREPLY=( $(compgen -f -- "$cur") )
}
complete -F _fmv fmv
"#;

const ZSH_COMPLETIONS: &str = r#"#compdef fmv

_arguments \
    '(-f --force)'{-f,--force}'[do not prompt before overwriting]' \
    '(-i --interactive)'{-i,--interactive}'[prompt before overwriting]' \
    '(-n --no-clobber)'{-n,--no-clobber}'[do not overwrite an existing file]' \
    '-u[update only newer files]' \
    '--update[update only newer files]' \
    '(-b --backup -n --no-clobber)'{-b,--backup}'[back up existing destination files]::control:(none off simple never existing nil numbered t)' \
    '(-S --suffix)'{-S,--suffix}'[override the usual backup suffix]:suffix:' \
    '--preserve=[preserve attributes on cross-filesystem copies]:attributes:' \
    '-v[explain what is being done]' \
    '--verbose[explain what is being done]' \
    '--json[emit machine-readable JSON events]' \
    '--dry-run[show what would happen without changing anything]' \
    '(-t --target-directory)'{-t,--target-directory}'[move all sources into DIR]:directory:_files -/' \
    '(-T --no-target-directory)'{-T,--no-target-directory}'[treat DEST as a normal file]' \
    '(-j --threads)'{-j,--threads}'[worker threads]:threads:' \
    '--generate-completions=[print shell completions]:shell:(bash zsh fish)' \
    '(-h --help)'{-h,--help}'[display help]' \
    '(-V --version)'{-V,--version}'[output version]' \
    '*:file:_files'

_fmv "$@"
"#;

const FISH_COMPLETIONS: &str = r#"complete -c fmv -s f -l force -d 'Do not prompt before overwriting'
complete -c fmv -s i -l interactive -d 'Prompt before overwriting'
complete -c fmv -s n -l no-clobber -d 'Do not overwrite an existing file'
complete -c fmv -s u -l update -d 'Move only when SOURCE is newer than DEST'
complete -c fmv -s b -l backup -x -a 'none off simple never existing nil numbered t' -d 'Make a backup of each existing destination file'
complete -c fmv -s S -l suffix -r -d 'Override the usual backup suffix'
complete -c fmv -l preserve -x -d 'Preserve attributes on cross-filesystem copies'
complete -c fmv -s v -l verbose -d 'Explain what is being done'
complete -c fmv -l json -d 'Emit machine-readable JSON events'
complete -c fmv -l dry-run -d 'Show what would happen without changing anything'
complete -c fmv -s t -l target-directory -r -d 'Move all sources into DIR'
complete -c fmv -s T -l no-target-directory -d 'Treat DEST as a normal file'
complete -c fmv -s j -l threads -r -d 'Worker threads'
complete -c fmv -l generate-completions -r -a 'bash zsh fish' -d 'Print shell completions'
complete -c fmv -s h -l help -d 'Display help'
complete -c fmv -s V -l version -d 'Output version'
complete -c fmv -F
"#;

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
    fn parses_completion_shells() {
        assert!(matches!(
            parse_args(&["--generate-completions", "bash"]).unwrap(),
            Invocation::Completions(CompletionShell::Bash)
        ));
        assert!(matches!(
            parse_args(&["--generate-completions=zsh"]).unwrap(),
            Invocation::Completions(CompletionShell::Zsh)
        ));
        assert!(matches!(
            parse_args(&["--generate-completions", "fish"]).unwrap(),
            Invocation::Completions(CompletionShell::Fish)
        ));
        assert!(parse_args(&["--generate-completions", "powershell"]).is_err());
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

    #[test]
    fn parses_backup_controls_and_suffix() {
        let Invocation::Run(options) = parse_args(&["-b", "a", "b"]).unwrap() else {
            panic!("expected run invocation");
        };
        assert_eq!(
            options.backup,
            Some(BackupOptions {
                control: BackupControl::Existing,
                suffix: OsString::from("~"),
            })
        );

        let Invocation::Run(options) = parse_args(&["--backup=numbered", "a", "b"]).unwrap() else {
            panic!("expected run invocation");
        };
        assert_eq!(
            options.backup.as_ref().unwrap().control,
            BackupControl::Numbered
        );

        let Invocation::Run(options) = parse_args(&["--backup", "-S", ".bak", "a", "b"]).unwrap()
        else {
            panic!("expected run invocation");
        };
        assert_eq!(
            options.backup.as_ref().unwrap().suffix,
            OsString::from(".bak")
        );

        let Invocation::Run(options) = parse_args(&["-bS.old", "a", "b"]).unwrap() else {
            panic!("expected run invocation");
        };
        assert_eq!(
            options.backup.as_ref().unwrap().suffix,
            OsString::from(".old")
        );

        let Invocation::Run(options) = parse_args(&["-b", "-S", "", "a", "b"]).unwrap() else {
            panic!("expected run invocation");
        };
        assert_eq!(options.backup.as_ref().unwrap().suffix, OsString::from("~"));

        let Invocation::Run(options) = parse_args(&["--backup=simple", "a", "b"]).unwrap() else {
            panic!("expected run invocation");
        };
        assert_eq!(
            options.backup.as_ref().unwrap().control,
            BackupControl::Simple
        );

        let Invocation::Run(options) = parse_args(&["--backup=none", "a", "b"]).unwrap() else {
            panic!("expected run invocation");
        };
        assert!(options.backup.is_none());

        assert!(parse_args(&["--backup=bogus", "a", "b"]).is_err());
        assert!(parse_args(&["-b", "-n", "a", "b"]).is_err());
        assert!(parse_args(&["-nb", "a", "b"]).is_err());
    }

    #[test]
    fn parses_preserve_attributes() {
        let Invocation::Run(options) = parse_args(&["a", "b"]).unwrap() else {
            panic!("expected run invocation");
        };
        assert_eq!(options.preserve, Preserve::all());

        let Invocation::Run(options) = parse_args(&["--preserve", "a", "b"]).unwrap() else {
            panic!("expected run invocation");
        };
        assert_eq!(options.preserve, Preserve::all());

        let Invocation::Run(options) =
            parse_args(&["--preserve=mode,ownership,links", "a", "b"]).unwrap()
        else {
            panic!("expected run invocation");
        };
        assert!(options.preserve.mode);
        assert!(options.preserve.ownership);
        assert!(options.preserve.links);
        assert!(!options.preserve.timestamps);
        assert!(!options.preserve.xattrs);

        let Invocation::Run(options) = parse_args(&["--preserve=timestamps", "a", "b"]).unwrap()
        else {
            panic!("expected run invocation");
        };
        assert_eq!(
            options.preserve,
            Preserve {
                mode: false,
                ownership: false,
                timestamps: true,
                links: false,
                xattrs: false,
                context: false,
            }
        );

        let Invocation::Run(options) = parse_args(&["--preserve=context", "a", "b"]).unwrap()
        else {
            panic!("expected run invocation");
        };
        assert!(options.preserve.context);
        assert!(!options.preserve.xattrs);

        assert!(parse_args(&["--preserve=bogus", "a", "b"]).is_err());
        assert!(parse_args(&["--preserve=", "a", "b"]).is_err());
    }
}
