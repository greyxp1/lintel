use std::io::{self, Write};
use std::process::{Child, Command, Output, Stdio};

pub fn piped(mut command: Command, input: Option<&[u8]>) -> io::Result<Child> {
  let mut child = command
    .stdin(if input.is_some() {
      Stdio::piped()
    } else {
      Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()?;
  if let Some(input) = input
    && let Some(mut stdin) = child.stdin.take()
  {
    let _ = stdin.write_all(input);
  }
  Ok(child)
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
