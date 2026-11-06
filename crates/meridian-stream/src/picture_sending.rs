//! Pictures going out, on a thread of their own: spread out at a pace, they take
//! milliseconds that the next frame should be being encoded in.

use std::{
    fs::File,
    io::{self, BufWriter, Write as _},
    net::{SocketAddr, UdpSocket},
    sync::{
        Arc,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use crate::{
    net::{self, secure::Channel, shards},
    serve::{ServeError, clock_us, send_sealed},
};

const BURST: usize = 16;
/// Pictures encoded and waiting, past which encoding waits for them: the newest
/// frame is then the one encoded next, not one from a while ago.
const MOST_WAITING: usize = 1;

/// A picture encoded and on its way.
pub struct Picture {
    pub address: SocketAddr,
    pub channel: Arc<Channel>,
    pub number: u32,
    pub refers_to: Option<u32>,
    /// Whether it is the last frame coded again finer.
    pub refines: bool,
    /// The quantizer it starts from, where that could be read.
    pub quantizer: Option<i32>,
    pub key: bool,
    pub stream: Vec<u8>,
    pub told_us: u64,
    pub after_input: u32,
    /// How much of its shards can be lost, and how fast they go out.
    pub overhead: f32,
    pub pace: u64,
    /// Bytes of the picture in each shard, for each to go in a datagram the
    /// way to the client carries whole.
    pub shard_bytes: usize,
    pub bits: u64,
    /// The rate the encoder was last told.
    pub told: u64,
}

pub struct PictureSending {
    pictures: SyncSender<Picture>,
}

impl PictureSending {
    /// Starts the thread, sending on `socket` and throwing away `lost_hundredths`
    /// hundredths of a percent of what it sends, to see what loss does.
    ///
    /// # Errors
    /// When the thread cannot be started.
    pub fn start(
        socket: Arc<UdpSocket>,
        lost_hundredths: u32,
        log: Option<BufWriter<File>>,
    ) -> io::Result<Self> {
        let (pictures, waiting) = mpsc::sync_channel(MOST_WAITING);
        thread::Builder::new()
            .name("picture sending".to_owned())
            .spawn(move || {
                Sending {
                    socket,
                    lost_hundredths,
                    log,
                    // Xorshift: nothing here has to be unpredictable.
                    random: clock_us() | 1,
                }
                .run(&waiting);
            })?;
        Ok(Self { pictures })
    }

    /// Sends a picture, waiting while the one before it is still going out.
    pub fn send(&self, picture: Picture) {
        if self.pictures.send(picture).is_err() {
            tracing::warn!("the thread sending pictures is gone");
        }
    }
}

struct Sending {
    socket: Arc<UdpSocket>,
    lost_hundredths: u32,
    log: Option<BufWriter<File>>,
    random: u64,
}

impl Sending {
    fn run(&mut self, waiting: &Receiver<Picture>) {
        while let Ok(picture) = waiting.recv() {
            let encoded_us = clock_us();
            match self.send(&picture) {
                Ok((shards, took)) => {
                    if let Err(error) = self.write_line(&picture, shards, encoded_us, took) {
                        tracing::warn!("the log of pictures stops: {error}");
                        self.log = None;
                    }
                }
                // What is lost for good is told by silence.
                Err(error) => tracing::warn!("cannot send a picture: {error}"),
            }
        }
    }

    fn write_line(
        &mut self,
        picture: &Picture,
        shards: usize,
        encoded_us: u64,
        took: Duration,
    ) -> io::Result<()> {
        let Some(log) = &mut self.log else {
            return Ok(());
        };
        writeln!(
            log,
            "picture n={} key={} refines={} qp={} refers={} bytes={} shards={shards} recovery={} encoded={:.3} sending={:.3} bits={} told={}",
            picture.number,
            u8::from(picture.key),
            u8::from(picture.refines),
            picture
                .quantizer
                .map_or_else(|| "-".to_owned(), |qp| qp.to_string()),
            picture
                .refers_to
                .map_or_else(|| "-".to_owned(), |to| to.to_string()),
            picture.stream.len(),
            shards::counts(picture.stream.len(), picture.overhead, picture.shard_bytes).1,
            (encoded_us - picture.told_us) as f64 / 1000.0,
            took.as_secs_f64() * 1000.0,
            picture.bits,
            picture.told,
        )?;
        log.flush()
    }

    fn loses_one(&mut self) -> bool {
        let mut x = self.random;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.random = x;
        (x % 10_000) < u64::from(self.lost_hundredths)
    }

    fn send(&mut self, picture: &Picture) -> Result<(usize, Duration), ServeError> {
        let cut = shards::cut(&picture.stream, picture.overhead, picture.shard_bytes)?;
        let counts = shards::counts(picture.stream.len(), picture.overhead, picture.shard_bytes);
        let headers = shards::headers(
            picture.number,
            picture.refers_to,
            picture.refines,
            picture.stream.len(),
            picture.told_us,
            picture.after_input,
            counts,
        );
        let started = Instant::now();
        let mut sent_bytes: u64 = 0;
        let mut plain = Vec::with_capacity(net::DATAGRAM);
        let mut out = Vec::with_capacity(net::DATAGRAM + 64);
        for (at, (mut header, shard)) in headers.zip(&cut).enumerate() {
            if at % BURST == 0 {
                let due = Duration::from_secs_f64(sent_bytes as f64 * 8.0 / picture.pace as f64);
                if let Some(left) = due.checked_sub(started.elapsed()) {
                    thread::sleep(left);
                }
            }
            if self.loses_one() {
                continue;
            }
            header.sent_us = clock_us();
            plain.clear();
            header.write(&mut plain);
            plain.extend_from_slice(shard);
            send_sealed(
                &self.socket,
                picture.address,
                &picture.channel,
                &plain,
                &mut out,
            )?;
            sent_bytes += out.len() as u64;
        }
        Ok((cut.len(), started.elapsed()))
    }
}
