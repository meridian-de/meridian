//! The module in the login and lock screen stacks as installed, run by
//! pamtester under `pam_wrapper`: their `login` is a password file of the
//! test's, and the keyring a socket that hears what is handed over.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixListener},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

use meridian_keyring::control;

const PAM_MATRIX: &str = "/usr/lib64/pam_wrapper/pam_matrix.so";
/// Sets the password items from the environment, after `pam_matrix` leaves
/// them blank.
const PAM_SET_ITEMS: &str = "/usr/lib64/pam_wrapper/pam_set_items.so";
const PAM_DATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data");
const PASSWORD: &str = "correct horse";

type Request = (u8, Vec<Vec<u8>>);

struct Stack {
    directory: tempfile::TempDir,
    user: String,
    heard: mpsc::Receiver<Request>,
}

impl Stack {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let user = user_name();
        let services = directory.path().join("services");
        fs::create_dir(&services).unwrap();
        let passdb = directory.path().join("passdb");
        fs::write(&passdb, format!("{user}:{PASSWORD}:login\n")).unwrap();
        let matrix = format!("{PAM_MATRIX} passdb={}", passdb.display());
        fs::write(
            services.join("login"),
            format!(
                "auth required {matrix}\nauth required {PAM_SET_ITEMS}\n\
                 account required {matrix}\n\
                 password required {matrix}\npassword required {PAM_SET_ITEMS}\n\
                 session required {matrix}\n"
            ),
        )
        .unwrap();
        let module = module().display().to_string();
        for service in ["meridian-login", "meridian-lock"] {
            let stack = fs::read_to_string(Path::new(PAM_DATA).join(format!("{service}.pam")))
                .unwrap()
                .replace("pam_meridian_keyring.so", &module);
            fs::write(services.join(service), stack).unwrap();
        }
        let runtime = directory.path().join("runtime");
        let socket = control::socket_path(&runtime);
        fs::create_dir_all(socket.parent().unwrap()).unwrap();
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700))
            .expect("runtime permissions set to 0700");
        let listener = UnixListener::bind(&socket).unwrap();
        let (tell, heard) = mpsc::channel();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut start = [0; 5];
                stream.read_exact(&mut start).unwrap();
                assert_eq!(&start[..4], control::MAGIC);
                let fields = match start[4] {
                    control::LOGIN | control::UNLOCK => 1,
                    control::CHANGE => 2,
                    _ => 0,
                };
                let request = (
                    start[4],
                    (0..fields)
                        .map(|_| {
                            let mut length = [0; 4];
                            stream.read_exact(&mut length).unwrap();
                            let mut field = vec![0; u32::from_le_bytes(length) as usize];
                            stream.read_exact(&mut field).unwrap();
                            field
                        })
                        .collect(),
                );
                stream.write_all(&[control::DONE]).unwrap();
                let _ = tell.send(request);
            }
        });
        Self {
            directory,
            user,
            heard,
        }
    }

    fn run(&self, service: &str, operations: &[&str], password: &str) -> Output {
        self.run_in(None, service, operations, password)
    }

    fn run_in(
        &self,
        desktop: Option<&str>,
        service: &str,
        operations: &[&str],
        password: &str,
    ) -> Output {
        let input = if operations.contains(&"chauthtok") {
            format!("{PASSWORD}\n{password}\n{password}\n")
        } else {
            format!("{password}\n")
        };
        let mut command = Command::new("pamtester");
        if let Some(desktop) = desktop {
            command
                .arg("-E")
                .arg(format!("XDG_SESSION_DESKTOP={desktop}"));
        }
        command
            .arg(service)
            .arg(&self.user)
            .args(operations)
            .env("LD_PRELOAD", "libpam_wrapper.so")
            .env("PAM_WRAPPER", "1")
            .env(
                "PAM_WRAPPER_SERVICE_DIR",
                self.directory.path().join("services"),
            )
            .env("XDG_RUNTIME_DIR", self.directory.path().join("runtime"))
            .env("PAM_AUTHTOK", password)
            .env("PAM_OLDAUTHTOK", PASSWORD)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    fn heard(&self) -> Option<Request> {
        self.heard.recv_timeout(Duration::from_millis(500)).ok()
    }
}

fn module() -> PathBuf {
    let deps = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    deps.join("libpam_meridian_keyring.so")
}

fn user_name() -> String {
    let output = Command::new("id").arg("-un").output().unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn succeeded(output: &Output) -> bool {
    output.status.success()
}

fn dynamic_has_nodelete(dynamic: &[u8]) -> bool {
    const DT_NULL: u64 = 0;
    const DT_FLAGS_1: u64 = 0x6fff_fffb;
    const DF_1_NODELETE: u64 = 0x0000_0008;

    for entry in dynamic.as_chunks::<16>().0 {
        let tag = u64::from_le_bytes(entry[0..8].try_into().expect("8-byte dynamic tag"));
        let value = u64::from_le_bytes(entry[8..16].try_into().expect("8-byte dynamic value"));
        if tag == DT_NULL {
            break;
        }
        if tag == DT_FLAGS_1 && value & DF_1_NODELETE != 0 {
            return true;
        }
    }
    false
}

fn read_le<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes
        .get(at..at.checked_add(N)?)
        .and_then(|slice| slice.try_into().ok())
}

fn elf_has_nodelete(bytes: &[u8]) -> bool {
    const ELF_MAGIC: &[u8; 4] = b"\x7fELF";
    const ELFCLASS64: u8 = 2;
    const ELFDATA2LSB: u8 = 1;
    const PT_DYNAMIC: u32 = 2;

    if bytes.get(..4) != Some(ELF_MAGIC.as_slice())
        || bytes.get(4) != Some(&ELFCLASS64)
        || bytes.get(5) != Some(&ELFDATA2LSB)
    {
        return false;
    }
    let (Some(phoff), Some(phentsize), Some(phnum)) = (
        read_le::<8>(bytes, 32).and_then(|raw| usize::try_from(u64::from_le_bytes(raw)).ok()),
        read_le::<2>(bytes, 54).map(|raw| usize::from(u16::from_le_bytes(raw))),
        read_le::<2>(bytes, 56).map(|raw| usize::from(u16::from_le_bytes(raw))),
    ) else {
        return false;
    };
    for index in 0..phnum {
        let Some(header) = phoff.checked_add(index * phentsize) else {
            return false;
        };
        if read_le::<4>(bytes, header).map(u32::from_le_bytes) != Some(PT_DYNAMIC) {
            continue;
        }
        let (Some(offset), Some(size)) = (
            read_le::<8>(bytes, header + 8)
                .and_then(|raw| usize::try_from(u64::from_le_bytes(raw)).ok()),
            read_le::<8>(bytes, header + 32)
                .and_then(|raw| usize::try_from(u64::from_le_bytes(raw)).ok()),
        ) else {
            return false;
        };
        if bytes
            .get(offset..offset.saturating_add(size))
            .is_some_and(dynamic_has_nodelete)
        {
            return true;
        }
    }
    false
}

#[test]
fn the_module_is_linked_nodelete() {
    let bytes = fs::read(module()).expect("the PAM module binary is readable");
    assert!(
        elf_has_nodelete(&bytes),
        "libpam_meridian_keyring.so must be linked with -z nodelete"
    );
}

#[test]
fn logging_in_hands_the_password_over_at_session_open() {
    let stack = Stack::new();
    let output = stack.run("meridian-login", &["authenticate"], PASSWORD);
    assert!(succeeded(&output), "{output:?}");
    assert_eq!(stack.heard(), None, "handed over before the session");
    let output = stack.run(
        "meridian-login",
        &["authenticate", "open_session", "close_session"],
        PASSWORD,
    );
    assert!(succeeded(&output), "{output:?}");
    assert_eq!(
        stack.heard(),
        Some((control::LOGIN, vec![PASSWORD.as_bytes().to_vec()]))
    );
}

#[test]
fn a_refused_password_is_not_handed_over() {
    let stack = Stack::new();
    let output = stack.run("meridian-login", &["authenticate"], "wrong");
    assert!(!succeeded(&output), "{output:?}");
    let output = stack.run("meridian-lock", &["authenticate", "setcred"], "wrong");
    assert!(!succeeded(&output), "{output:?}");
    assert_eq!(stack.heard(), None);
}

#[test]
fn a_session_without_a_password_has_the_keyring_started() {
    let stack = Stack::new();
    let output = stack.run("meridian-login", &["open_session"], "");
    assert!(succeeded(&output), "{output:?}");
    assert_eq!(stack.heard(), Some((control::START, Vec::new())));
}

#[test]
fn another_desktops_session_is_left_alone() {
    let stack = Stack::new();
    let login = ["authenticate", "open_session"];
    let output = stack.run_in(Some("elsewhere"), "meridian-login", &login, PASSWORD);
    assert!(succeeded(&output), "{output:?}");
    assert_eq!(stack.heard(), None);
    let output = stack.run_in(Some("meridian"), "meridian-login", &login, PASSWORD);
    assert!(succeeded(&output), "{output:?}");
    assert_eq!(
        stack.heard().map(|(operation, _)| operation),
        Some(control::LOGIN)
    );
}

#[test]
fn the_lock_screen_hands_the_password_over_once_accepted() {
    let stack = Stack::new();
    let output = stack.run("meridian-lock", &["authenticate", "setcred"], PASSWORD);
    assert!(succeeded(&output), "{output:?}");
    assert_eq!(
        stack.heard(),
        Some((control::UNLOCK, vec![PASSWORD.as_bytes().to_vec()]))
    );
}

#[test]
fn a_password_changed_at_login_hands_both_over() {
    let stack = Stack::new();
    let output = stack.run(
        "meridian-login",
        &["chauthtok", "open_session"],
        "battery staple",
    );
    assert!(succeeded(&output), "{output:?}");
    assert_eq!(
        stack.heard(),
        Some((
            control::CHANGE,
            vec![PASSWORD.as_bytes().to_vec(), b"battery staple".to_vec()]
        ))
    );
}

#[test]
fn without_a_keyring_the_login_goes_on() {
    let stack = Stack::new();
    fs::remove_file(control::socket_path(
        &stack.directory.path().join("runtime"),
    ))
    .unwrap();
    let output = stack.run(
        "meridian-login",
        &["authenticate", "open_session"],
        PASSWORD,
    );
    assert!(succeeded(&output), "{output:?}");
}

#[test]
fn insecure_runtime_dir_is_never_given_the_password() {
    let stack = Stack::new();
    fs::set_permissions(
        stack.directory.path().join("runtime"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("runtime permissions set to 0755");
    let output = stack.run("meridian-lock", &["authenticate", "setcred"], PASSWORD);
    assert!(succeeded(&output), "{output:?}");
    assert_eq!(
        stack.heard(),
        None,
        "password was handed over through a mode 0755 XDG_RUNTIME_DIR"
    );
}
