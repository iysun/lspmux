//! Windows 上把 argv[0] 收成 `CreateProcess` 能启动的程序。
//!
//! 标准库不查 `PATHEXT`，裸名字只补 `.exe`。同名文件优先于按扩展名查找，
//! 这样 `jdtls.bat`（末尾有 `pause`）不会盖过旁边的 shebang 脚本。
//! 批处理把磁盘上的绝对路径交给 `Command`，转义和 `cmd.exe` 由标准库做。

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

pub struct Resolved {
    pub program: OsString,
    pub args: Vec<OsString>,
}

pub fn resolve(argv: &[String]) -> Result<Resolved> {
    anyhow::ensure!(!argv.is_empty(), "empty argv");
    #[cfg(windows)]
    {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        resolve_with(&argv[0], &argv[1..], &dirs, &pathext_from_env())
    }
    #[cfg(not(windows))]
    {
        Ok(Resolved {
            program: OsString::from(&argv[0]),
            args: argv[1..].iter().map(OsString::from).collect(),
        })
    }
}

pub fn stdio_command(argv: &[String]) -> Result<tokio::process::Command> {
    let resolved = resolve(argv)?;
    let mut cmd = tokio::process::Command::new(resolved.program);
    cmd.args(&resolved.args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    Ok(cmd)
}

#[cfg(windows)]
fn resolve_with(
    program: &str,
    args: &[String],
    dirs: &[PathBuf],
    pathext: &[String],
) -> Result<Resolved> {
    let (found, prefix) = lookup(program, dirs, pathext, 0)?;
    let mut out = Vec::with_capacity(prefix.len() + args.len());
    out.extend(prefix.into_iter().map(OsString::from));
    out.extend(args.iter().map(OsString::from));
    Ok(Resolved {
        program: found.into_os_string(),
        args: out,
    })
}

#[cfg(windows)]
fn lookup(
    name: &str,
    dirs: &[PathBuf],
    pathext: &[String],
    depth: u8,
) -> Result<(PathBuf, Vec<String>)> {
    if depth > 2 {
        bail!("shebang chain too deep at {name}");
    }
    if let Some(file) = find_file(name, dirs, pathext) {
        return classify(&file, dirs, pathext, depth);
    }
    // CPython 的 Windows 安装通常只有 python.exe，对不上 shebang 里的 python3。
    if name == "python3" {
        if let Some(file) = find_file("python", dirs, pathext) {
            return classify(&file, dirs, pathext, depth);
        }
    }
    bail!("cannot find {name} on PATH")
}

#[cfg(windows)]
fn find_file(name: &str, dirs: &[PathBuf], pathext: &[String]) -> Option<PathBuf> {
    if is_explicit_path(name) {
        let path = PathBuf::from(name);
        if path.is_file() {
            return Some(path);
        }
        if Path::new(name).extension().is_none() {
            for ext in launchable(pathext) {
                let candidate = PathBuf::from(format!("{name}{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        return None;
    }

    // 不查当前目录。工程根里放一个同名 .bat 就会抢在 PATH 前面。
    for dir in dirs {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    for dir in dirs {
        for ext in launchable(pathext) {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(windows)]
fn classify(
    file: &Path,
    dirs: &[PathBuf],
    pathext: &[String],
    depth: u8,
) -> Result<(PathBuf, Vec<String>)> {
    match extension(file).as_deref() {
        Some(".exe" | ".com" | ".bat" | ".cmd") => return Ok((file.to_path_buf(), Vec::new())),
        _ => {}
    }
    if let Some(rest) = read_shebang(file)? {
        let (interp, shebang_args) = parse_shebang(&rest)?;
        let (program, mut args) = lookup(&interp, dirs, pathext, depth + 1)
            .with_context(|| format!("shebang interpreter for {}", file.display()))?;
        args.extend(shebang_args);
        args.push(file.to_string_lossy().into_owned());
        return Ok((program, args));
    }
    Ok((file.to_path_buf(), Vec::new()))
}

#[cfg(windows)]
fn read_shebang(path: &Path) -> Result<Option<String>> {
    let mut file =
        std::fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let mut buf = [0u8; 256];
    let n = file.read(&mut buf)?;
    let text = String::from_utf8_lossy(&buf[..n]);
    let line = text.lines().next().unwrap_or("");
    let line = line.strip_prefix('\u{feff}').unwrap_or(line);
    Ok(line.strip_prefix("#!").map(|rest| rest.trim().to_string()))
}

#[cfg(windows)]
fn parse_shebang(rest: &str) -> Result<(String, Vec<String>)> {
    let mut parts = rest.split_whitespace();
    let first = parts.next().context("empty shebang")?;
    let base = Path::new(first)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(first);
    if base.eq_ignore_ascii_case("env") {
        let prog = parts.next().context("shebang env missing interpreter")?;
        if prog.starts_with('-') {
            bail!("unsupported shebang: {rest}");
        }
        return Ok((prog.to_string(), parts.map(str::to_string).collect()));
    }
    if Path::new(first).is_file() {
        return Ok((first.to_string(), parts.map(str::to_string).collect()));
    }
    Ok((base.to_string(), parts.map(str::to_string).collect()))
}

#[cfg(windows)]
fn is_explicit_path(name: &str) -> bool {
    name.contains('/') || name.contains('\\') || Path::new(name).is_absolute()
}

#[cfg(windows)]
fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| format!(".{}", ext.to_ascii_lowercase()))
}

#[cfg(windows)]
fn pathext_from_env() -> Vec<String> {
    let raw = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
    raw.split(';')
        .map(str::trim)
        .filter(|ext| !ext.is_empty())
        .map(|ext| {
            let lower = ext.to_ascii_lowercase();
            if lower.starts_with('.') {
                lower
            } else {
                format!(".{lower}")
            }
        })
        .collect()
}

#[cfg(windows)]
fn launchable(pathext: &[String]) -> impl Iterator<Item = String> + '_ {
    pathext.iter().filter_map(|ext| {
        let lower = ext.to_ascii_lowercase();
        matches!(lower.as_str(), ".com" | ".exe" | ".bat" | ".cmd").then_some(lower)
    })
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn pathext() -> Vec<String> {
        [".COM", ".EXE", ".BAT", ".CMD", ".JS"]
            .into_iter()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn shebang_beats_bat_in_the_same_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("python.cmd"), "@echo off\r\n").unwrap();
        std::fs::write(
            dir.path().join("jdtls"),
            "#!/usr/bin/env python3\nprint('ok')\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("jdtls.bat"), "@echo off\r\npause\r\n").unwrap();

        let resolved = resolve_with(
            "jdtls",
            &["--stdio".into()],
            &[dir.path().to_path_buf()],
            &pathext(),
        )
        .unwrap();
        let program = resolved.program.to_string_lossy().to_ascii_lowercase();
        assert!(program.ends_with("python.cmd"), "{program}");
        assert_eq!(resolved.args.len(), 2);
        assert!(resolved.args[0].to_string_lossy().ends_with("jdtls"));
        assert_eq!(resolved.args[1], "--stdio");
    }

    #[test]
    fn python3_falls_back_to_python() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("python.exe"), "").unwrap();
        std::fs::write(dir.path().join("tool"), "#!/usr/bin/env python3\n").unwrap();

        let resolved = resolve_with("tool", &[], &[dir.path().to_path_buf()], &pathext()).unwrap();
        assert!(
            resolved
                .program
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with("python.exe")
        );
    }

    #[test]
    fn cmd_on_path_is_the_absolute_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("hello.cmd"), "@echo off\r\necho hi\r\n").unwrap();

        let resolved = resolve_with("hello", &[], &[dir.path().to_path_buf()], &pathext()).unwrap();
        assert!(
            resolved
                .program
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with("hello.cmd")
        );
        assert!(resolved.args.is_empty());

        use std::os::windows::process::CommandExt;
        let output = std::process::Command::new(&resolved.program)
            .args(&resolved.args)
            .creation_flags(0x0800_0000)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hi");
    }

    #[test]
    fn script_extension_is_not_a_launcher() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("tool.js"), "").unwrap();
        let err = match resolve_with("tool", &[], &[dir.path().to_path_buf()], &pathext()) {
            Err(err) => err,
            Ok(_) => panic!("js file must not be launched"),
        };
        assert!(err.to_string().contains("cannot find tool"));
    }
}
