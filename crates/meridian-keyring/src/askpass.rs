//! The daemon's binary as `SSH_ASKPASS`: ssh-add and the private agent run
//! it, and it asks the daemon over a socket of its own, then prints the
//! answer as OpenSSH expects. ssh-add asks for a passphrase; the agent asks
//! whether a key added with `-c` may be used.
//!
//! A request is "MKA1", the prompt and `SSH_ASKPASS_PROMPT`, each a u32
//! little-endian length and bytes. The answer is 0, a length and the
//! passphrase, or 1 for no.

use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    process::ExitCode,
    time::Duration,
};

use zeroize::Zeroizing;

/// Where the askpass finds the daemon; set only for what the daemon runs.
pub const VARIABLE: &str = "MERIDIAN_KEYRING_ASKPASS";
const MAGIC: &[u8; 4] = b"MKA1";
const YES: u8 = 0;
const NO: u8 = 1;
const MAX_PROMPT: usize = 4096;
const MAX_ANSWER: usize = 1024;
const ANSWER_WITHIN: Duration = Duration::from_mins(10);

/// Asks the daemon at `socket`, printing what it answers; fails for no.
pub fn run(socket: &Path, prompt: &str, kind: &str) -> ExitCode {
    match ask(socket, prompt, kind) {
        Ok(Some(answer)) => {
            let mut output = Zeroizing::new(answer.to_vec());
            output.push(b'\n');
            if io::stdout().write_all(&output).is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Ok(None) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("meridian-keyring askpass: {error}");
            ExitCode::FAILURE
        }
    }
}

fn ask(socket: &Path, prompt: &str, kind: &str) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(ANSWER_WITHIN))?;
    let mut request = MAGIC.to_vec();
    for field in [prompt, kind] {
        let field = &field.as_bytes()[..field.len().min(MAX_PROMPT)];
        request.extend_from_slice(&(field.len() as u32).to_le_bytes());
        request.extend_from_slice(field);
    }
    stream.write_all(&request)?;
    let mut answer = [0];
    stream.read_exact(&mut answer)?;
    if answer[0] != YES {
        return Ok(None);
    }
    let mut length = [0; 4];
    stream.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if length > MAX_ANSWER {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "an answer too long",
        ));
    }
    let mut answer = Zeroizing::new(vec![0; length]);
    stream.read_exact(&mut answer)?;
    Ok(Some(answer))
}

/// What an askpass asks: the prompt, and what kind of prompt it is.
pub struct Question {
    pub prompt: String,
    pub kind: String,
}

/// Why an askpass request was not read.
#[derive(Debug, thiserror::Error)]
pub enum QuestionError {
    #[error(transparent)]
    Read(#[from] io::Error),
    #[error("not an askpass request")]
    NotOne,
    #[error("an askpass prompt of {0} bytes")]
    TooLong(usize),
}

pub fn read_question(stream: &mut impl Read) -> Result<Question, QuestionError> {
    let mut magic = [0; 4];
    stream.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(QuestionError::NotOne);
    }
    let mut field = || {
        let mut length = [0; 4];
        stream.read_exact(&mut length)?;
        let length = u32::from_le_bytes(length) as usize;
        if length > MAX_PROMPT {
            return Err(QuestionError::TooLong(length));
        }
        let mut bytes = vec![0; length];
        stream.read_exact(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    Ok(Question {
        prompt: field()?,
        kind: field()?,
    })
}

/// The answer to send: the passphrase, an empty yes, or no.
pub fn encode_answer(answer: Option<&[u8]>) -> Zeroizing<Vec<u8>> {
    let Some(answer) = answer.filter(|answer| answer.len() <= MAX_ANSWER) else {
        return Zeroizing::new(vec![NO]);
    };
    let mut bytes = Zeroizing::new(Vec::with_capacity(5 + answer.len()));
    bytes.push(YES);
    bytes.extend_from_slice(&(answer.len() as u32).to_le_bytes());
    bytes.extend_from_slice(answer);
    bytes
}

#[cfg(test)]
mod tests {
    use std::{os::unix::net::UnixListener, thread};

    use super::*;

    #[test]
    fn a_question_is_answered() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("askpass");
        let listener = UnixListener::bind(&path).unwrap();
        let daemon = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let question = read_question(&mut stream).unwrap();
            stream.write_all(&encode_answer(Some(b"hunter2"))).unwrap();
            question
        });
        let answer = ask(&path, "Enter passphrase for id_ed25519:", "").unwrap();
        assert_eq!(answer.as_deref().map(Vec::as_slice), Some(&b"hunter2"[..]));
        let question = daemon.join().unwrap();
        assert_eq!(question.prompt, "Enter passphrase for id_ed25519:");
        assert_eq!(question.kind, "");
    }

    #[test]
    fn no_is_no() {
        assert_eq!(*encode_answer(None), [NO]);
        assert_eq!(*encode_answer(Some(&[0; MAX_ANSWER + 1])), [NO]);
        assert_eq!(*encode_answer(Some(b"")), [YES, 0, 0, 0, 0]);
    }

    #[test]
    fn other_requests_are_refused() {
        assert!(read_question(&mut &b"MKC1"[..]).is_err());
        let mut long = MAGIC.to_vec();
        long.extend_from_slice(&(MAX_PROMPT as u32 + 1).to_le_bytes());
        assert!(read_question(&mut &long[..]).is_err());
    }
}
