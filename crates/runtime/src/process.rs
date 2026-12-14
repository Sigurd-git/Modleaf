use std::ffi::CString;
use std::io::{self, PipeReader, PipeWriter, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::ExitStatus;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};

use modleaf_sdk::LIMIT;

pub(super) const TIMEOUT: Duration = Duration::from_secs(5);
const INTERVAL: Duration = Duration::from_millis(20);

struct SpawnActions(libc::posix_spawn_file_actions_t);

impl Drop for SpawnActions {
    fn drop(&mut self) {
        // SAFETY: self.0 was initialized by posix_spawn_file_actions_init.
        unsafe { libc::posix_spawn_file_actions_destroy(&mut self.0) };
    }
}

struct SpawnAttributes(libc::posix_spawnattr_t);

impl Drop for SpawnAttributes {
    fn drop(&mut self) {
        // SAFETY: self.0 was initialized by posix_spawnattr_init.
        unsafe { libc::posix_spawnattr_destroy(&mut self.0) };
    }
}

fn posix_result(result: libc::c_int) -> io::Result<()> {
    (result == 0)
        .then_some(())
        .ok_or_else(|| io::Error::from_raw_os_error(result))
}

fn wait(pid: libc::pid_t, flags: libc::c_int) -> io::Result<Option<ExitStatus>> {
    loop {
        let mut status = 0;
        // SAFETY: this PID refers to an owned child and status is writable.
        let result = unsafe { libc::waitpid(pid, &mut status, flags) };
        if result > 0 {
            return Ok(Some(ExitStatus::from_raw(status)));
        }
        if result == 0 {
            return Ok(None);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

struct Job(Option<libc::pid_t>);

impl Job {
    fn pid(&self) -> libc::pid_t {
        self.0.expect("job owns its child until reaping")
    }

    fn stop_group(pid: libc::pid_t) {
        // SAFETY: this Job owns a child that was given its own process group.
        // The unreaped leader reserves the group ID while we signal it.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
    }

    fn finish(mut self) -> Result<ExitStatus> {
        let pid = self.0.take().expect("job owns its child until reaping");
        Self::stop_group(pid);
        // waitid with WNOWAIT already observed this exact child exit.
        wait(pid, 0)?.context("could not reap the plug-in process")
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(pid) = self.0.take() {
            Self::stop_group(pid);
            // Keep the call bounded after giving a misbehaving plug-in its
            // deadline. The separate reaper owns the child if it has not exited.
            if matches!(wait(pid, libc::WNOHANG), Ok(None)) {
                let _ = std::thread::Builder::new()
                    .name("modleaf-plugin-reaper".into())
                    .spawn(move || {
                        let _ = wait(pid, 0);
                    });
            }
        }
    }
}

fn spawn(program: &Path, cwd: &Path) -> Result<(Job, PipeWriter, PipeReader)> {
    let program = CString::new(program.as_os_str().as_bytes())?;
    let cwd = CString::new(cwd.as_os_str().as_bytes())?;
    let (input_reader, input_writer) = io::pipe()?;
    let (output_reader, output_writer) = io::pipe()?;
    let pipes = [
        input_reader.as_raw_fd(),
        input_writer.as_raw_fd(),
        output_reader.as_raw_fd(),
        output_writer.as_raw_fd(),
    ];
    ensure!(
        pipes.iter().all(|fd| *fd > libc::STDERR_FILENO),
        "the plug-in host's standard descriptors are unavailable"
    );
    let mut raw_actions = std::mem::MaybeUninit::uninit();
    let mut raw_attributes = std::mem::MaybeUninit::uninit();
    // SAFETY: init only writes to its output and a successful result initializes it.
    let mut actions = unsafe {
        posix_result(libc::posix_spawn_file_actions_init(
            raw_actions.as_mut_ptr(),
        ))?;
        SpawnActions(raw_actions.assume_init())
    };
    // SAFETY: init only writes to its output and a successful result initializes it.
    let mut attrs = unsafe {
        posix_result(libc::posix_spawnattr_init(raw_attributes.as_mut_ptr()))?;
        SpawnAttributes(raw_attributes.assume_init())
    };
    #[cfg(target_os = "macos")]
    let flags = libc::POSIX_SPAWN_SETPGROUP | libc::POSIX_SPAWN_CLOEXEC_DEFAULT;
    #[cfg(target_os = "linux")]
    let flags = libc::POSIX_SPAWN_SETPGROUP;

    let mut pid: libc::pid_t = 0;
    let args = [program.as_ptr().cast_mut(), std::ptr::null_mut()];
    let environment = [std::ptr::null_mut()];
    // SAFETY: descriptors and C strings remain live until posix_spawn returns.
    // The arrays are NUL-terminated. This directly spawns the given executable
    // path and does not use a shell, a PATH search, or shell fallback.
    unsafe {
        posix_result(libc::posix_spawnattr_setflags(
            &mut attrs.0,
            flags as libc::c_short,
        ))?;
        posix_result(libc::posix_spawnattr_setpgroup(&mut attrs.0, 0))?;
        posix_result(libc::posix_spawn_file_actions_addchdir_np(
            &mut actions.0,
            cwd.as_ptr(),
        ))?;
        posix_result(libc::posix_spawn_file_actions_adddup2(
            &mut actions.0,
            pipes[0],
            libc::STDIN_FILENO,
        ))?;
        posix_result(libc::posix_spawn_file_actions_adddup2(
            &mut actions.0,
            pipes[3],
            libc::STDOUT_FILENO,
        ))?;
        posix_result(libc::posix_spawn_file_actions_addopen(
            &mut actions.0,
            libc::STDERR_FILENO,
            c"/dev/null".as_ptr(),
            libc::O_WRONLY,
            0,
        ))?;
        posix_result(libc::posix_spawn(
            &mut pid,
            program.as_ptr(),
            &actions.0,
            &attrs.0,
            args.as_ptr(),
            environment.as_ptr(),
        ))
        .context("could not start the plug-in executable")?;
    }
    ensure!(pid > 0, "could not identify the spawned plug-in");
    Ok((Job(Some(pid)), input_writer, output_reader))
}

fn nonblocking(fd: RawFd) -> Result<()> {
    // SAFETY: fd is the child's owned pipe descriptor borrowed for this call.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags == -1 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: fd is live and F_SETFL expects the new descriptor flags.
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

fn exited_without_reaping(pid: libc::pid_t) -> Result<bool> {
    // SAFETY: zero is valid initial storage for the output-only siginfo_t.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: this call observes our child and writes to a live siginfo_t.
    let status = unsafe {
        libc::waitid(
            libc::P_PID,
            pid as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOWAIT | libc::WNOHANG,
        )
    };
    if status != 0 {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted {
            return Ok(false);
        }
        return Err(error.into());
    }
    // SAFETY: info is either populated by waitid, or remains zero-initialized
    // when the requested child has not reported an exit.
    Ok(unsafe { info.si_pid() } != 0)
}

pub(super) fn execute(program: &Path, cwd: &Path, input: &[u8]) -> Result<Vec<u8>> {
    execute_for(program, cwd, input, TIMEOUT)
}

fn execute_for(program: &Path, cwd: &Path, input: &[u8], timeout: Duration) -> Result<Vec<u8>> {
    let (job, input_pipe, output_pipe) = spawn(program, cwd)?;
    let end = Instant::now() + timeout;
    nonblocking(input_pipe.as_raw_fd())?;
    nonblocking(output_pipe.as_raw_fd())?;
    let mut stdin = Some(input_pipe);
    let mut stdout = Some(output_pipe);

    let mut sent = 0;
    let mut output = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        ensure!(Instant::now() < end, "plug-in execution timed out");
        if let Some(pipe) = &mut stdin {
            match pipe.write(&input[sent..]) {
                Ok(written) => {
                    sent += written;
                    if sent == input.len() {
                        stdin = None;
                    }
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Err(err) if err.kind() == io::ErrorKind::BrokenPipe => {
                    bail!("plug-in closed its input early")
                }
                Err(err) => return Err(err).context("failed to send plug-in input"),
            }
        }
        if let Some(pipe) = &mut stdout {
            match pipe.read(&mut buffer) {
                Ok(0) => stdout = None,
                Ok(count) => {
                    ensure!(
                        output.len() + count <= LIMIT,
                        "plug-in output exceeded the protocol limit"
                    );
                    output.extend_from_slice(&buffer[..count]);
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Err(err) => return Err(err).context("could not read the plug-in output"),
            }
        }
        if stdin.is_none() && stdout.is_none() && exited_without_reaping(job.pid())? {
            let status = job.finish()?;
            ensure!(status.success(), "plug-in exited unsuccessfully");
            return Ok(output);
        }

        let mut fds = [
            libc::pollfd {
                fd: stdin.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                events: libc::POLLOUT,
                revents: 0,
            },
            libc::pollfd {
                fd: stdout.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let delay = end
            .saturating_duration_since(Instant::now())
            .min(INTERVAL)
            .as_millis();
        // SAFETY: the array contains precisely two valid pollfd structures.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, delay as i32) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error.into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use std::time::{Duration, Instant};

    use tempfile::TempDir;

    use super::execute_for;

    fn binary(source: &str) -> (TempDir, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let source_path = tmp.path().join("fixture.rs");
        std::fs::write(&source_path, source).unwrap();
        let executable = tmp.path().join("fixture");
        let compiler = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        assert!(
            Command::new(compiler)
                .arg(&source_path)
                .arg("-o")
                .arg(&executable)
                .status()
                .unwrap()
                .success()
        );
        (tmp, executable)
    }

    #[test]
    fn receives_only_protocol_bytes_under_a_cleared_environment() {
        let (dir, exe) = binary(
            r#"
            use std::io::{Read, Write};
            fn main() {
                assert!(std::env::vars().next().is_none());
                let mut buf = Vec::new();
                std::io::stdin().read_to_end(&mut buf).unwrap();
                std::io::stdout().write_all(&buf).unwrap();
            }
        "#,
        );
        let request = vec![b'X'; 512000];
        assert_eq!(
            execute_for(&exe, dir.path(), &request, Duration::from_secs(2)).unwrap(),
            request
        );
    }

    #[test]
    fn blocks_excess_output() {
        let (dir, exe) = binary(
            r#"
            use std::io::Write;
            fn main() { std::io::stdout().write_all(&vec![b'X'; 600_000]).unwrap(); }
        "#,
        );
        let result = execute_for(&exe, dir.path(), b"", Duration::from_secs(2));
        assert!(result.unwrap_err().to_string().contains("output exceeded"));
    }

    #[test]
    fn invalid_executable_is_not_retried_with_a_shell() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("invalid");
        std::fs::write(&executable, "printf unexpected").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let error = execute_for(&executable, dir.path(), b"", Duration::from_secs(1)).unwrap_err();
        assert!(error.to_string().contains("could not start"));
    }

    #[test]
    fn times_out_even_if_a_child_keeps_the_output_pipe() {
        let (dir, exe) = binary(
            r#"
            use std::process::Command;
            use std::io::Write;
            fn main() {
                if std::env::args().len() > 1 {
                    let mut f = std::fs::OpenOptions::new().create(true).append(true).open("heartbeat").unwrap();
                    for _ in 0..500 {
                        f.write_all(b"x").unwrap();
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                } else {
                    let mut descendant = Command::new(std::env::current_exe().unwrap());
                    descendant.arg("hold-pipe");
                    let _ = descendant.spawn().unwrap();
                }
            }
        "#,
        );
        let start = Instant::now();
        let result = execute_for(&exe, dir.path(), b"", Duration::from_millis(180));
        assert!(result.unwrap_err().to_string().contains("timed out"));
        assert!(start.elapsed() < Duration::from_secs(2));
        let heartbeat = dir.path().join("heartbeat");
        let count = std::fs::metadata(&heartbeat).unwrap().len();
        assert!(count > 0);
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(std::fs::metadata(&heartbeat).unwrap().len(), count);
    }
}
