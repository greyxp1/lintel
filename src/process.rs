use std::io::{self, Write};
use std::process::{Command, Output, Stdio};

pub fn run(program: &str, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, String> {
  let mut command = Command::new(program);
  command.args(args);
  output(command, input)
}

/// Runs `command` with `input` on its stdin, returning its stdout or the last line of its stderr.
pub fn output(mut command: Command, input: Option<&[u8]>) -> Result<Vec<u8>, String> {
  let program = command.get_program().to_string_lossy().into_owned();
  let output = command
    .stdin(if input.is_some() {
      Stdio::piped()
    } else {
      Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .and_then(|mut child| {
      std::thread::scope(|scope| {
        if let Some(input) = input
          && let Some(mut stdin) = child.stdin.take()
        {
          scope.spawn(move || {
            let _ = stdin.write_all(input);
          });
        }
        child.wait_with_output()
      })
    })
    .map_err(|error| format!("Could not run {program}: {error}"))?;
  stdout(&program, output)
}

pub fn stdout(program: &str, output: Output) -> Result<Vec<u8>, String> {
  if output.status.success() {
    Ok(output.stdout)
  } else {
    Err(failure(program, &String::from_utf8_lossy(&output.stderr)))
  }
}

/// Returns the last line of `stderr`, or a generic failure for `program`.
pub fn failure(program: &str, stderr: &str) -> String {
  stderr
    .lines()
    .map(str::trim)
    .rfind(|line| !line.is_empty())
    .map_or_else(|| format!("{program} failed"), str::to_owned)
}

/// Downloads `url` with curl, giving up after six seconds or `max_size` bytes.
pub fn download(url: &str, max_size: &str, args: &[&str]) -> io::Result<Output> {
  Command::new("curl")
    .args([
      "--fail",
      "--silent",
      "--max-time",
      "6",
      "--max-filesize",
      max_size,
    ])
    .args(args)
    .args(["--", url])
    .output()
}

pub fn copy(data: &[u8], args: &[&str]) -> Result<(), String> {
  // The forked clipboard server would otherwise hold output pipes open.
  let mut child = Command::new("wl-copy")
    .args(args)
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    .map_err(|error| format!("Could not run wl-copy: {error}"))?;
  if let Some(mut stdin) = child.stdin.take() {
    let _ = stdin.write_all(data);
  }
  match child.wait() {
    Ok(status) if status.success() => Ok(()),
    _ => Err("Could not copy to the clipboard".into()),
  }
}
