use std::io::{self, Write};
use std::process::{Command, Output, Stdio};

pub fn output(mut command: Command, input: Option<&[u8]>) -> io::Result<Output> {
  let mut child = command
    .stdin(if input.is_some() {
      Stdio::piped()
    } else {
      Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()?;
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
}

pub fn stdout(program: &str, output: Output) -> Result<Vec<u8>, String> {
  if output.status.success() {
    Ok(output.stdout)
  } else {
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(
      stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map_or_else(|| format!("{program} failed"), str::to_owned),
    )
  }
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
