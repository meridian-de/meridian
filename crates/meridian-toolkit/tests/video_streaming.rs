//! Integration tests for [`VideoPlayer`] local & streaming playback, controls,
//! subtitles, sleep inhibition, and MPRIS2 over loopback HTTP and private D-Bus.

use std::{collections::HashMap, time::Duration};

use meridian_testing::{Bus, Reply, Service, wait_until};
use meridian_toolkit::{
    App, Body, Context, Page, Subscription,
    testing::AppDriver,
    video::{MprisIdentity, VideoEvent, VideoMetadata, VideoPlayer, VideoState, video_player},
};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

mod fixtures {
    use std::time::Duration;

    use meridian_toolkit::video::{LiveEncoderConfig, LiveVideoEncoder, VideoCodec};

    pub fn encode_h264_keyframes(width: u32, height: u32, count: usize) -> Vec<Vec<u8>> {
        let mut encoder = LiveVideoEncoder::open(LiveEncoderConfig {
            codec: VideoCodec::H264,
            width,
            height,
            fps: 1,
            bitrate_bps: 250_000,
        })
        .expect("H.264 live encoder opens");
        let rgba = vec![80_u8; (width * height * 4) as usize];
        (0..count)
            .map(|idx| {
                encoder.request_keyframe();
                let pts = Duration::from_secs(idx as u64);
                encoder
                    .encode_rgba(&rgba, (width * 4) as usize, pts)
                    .expect("encodes H.264 keyframe")
                    .data
            })
            .collect()
    }

    fn split_annex_b(data: &[u8]) -> Vec<&[u8]> {
        let mut starts = Vec::new();
        let mut i = 0;
        while i + 3 <= data.len() {
            if i + 4 <= data.len() && data[i..i + 4] == [0, 0, 0, 1] {
                starts.push((i, 4));
                i += 4;
            } else if data[i..i + 3] == [0, 0, 1] {
                starts.push((i, 3));
                i += 3;
            } else {
                i += 1;
            }
        }
        starts
            .iter()
            .enumerate()
            .filter_map(|(idx, &(pos, len))| {
                let end = starts.get(idx + 1).map_or(data.len(), |&(next, _)| next);
                let unit = &data[pos + len..end];
                (!unit.is_empty()).then_some(unit)
            })
            .collect()
    }

    fn box_of(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
        let size = (8 + body.len()) as u32;
        let mut out = Vec::with_capacity(size as usize);
        out.extend_from_slice(&size.to_be_bytes());
        out.extend_from_slice(&kind);
        out.extend_from_slice(body);
        out
    }

    fn full_box(kind: [u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
        let mut full = Vec::with_capacity(4 + body.len());
        full.push(version);
        full.extend_from_slice(&flags.to_be_bytes()[1..]);
        full.extend_from_slice(body);
        box_of(kind, &full)
    }

    fn tkhd(track_id: u32, width: u32, height: u32) -> Vec<u8> {
        let identity = [0x0001_0000_i32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];
        let mut body = vec![0_u8; 8];
        body.extend_from_slice(&track_id.to_be_bytes());
        body.extend_from_slice(&0_u32.to_be_bytes());
        body.extend_from_slice(&0_u32.to_be_bytes());
        body.extend_from_slice(&[0_u8; 16]);
        for entry in identity {
            body.extend_from_slice(&entry.to_be_bytes());
        }
        body.extend_from_slice(&(width << 16).to_be_bytes());
        body.extend_from_slice(&(height << 16).to_be_bytes());
        full_box(*b"tkhd", 0, 3, &body)
    }

    fn pack_iso639(lang: [u8; 3]) -> u16 {
        (u16::from(lang[0].saturating_sub(0x60)) << 10)
            | (u16::from(lang[1].saturating_sub(0x60)) << 5)
            | u16::from(lang[2].saturating_sub(0x60))
    }

    fn sample_tables(
        sample_desc: Vec<u8>,
        sample_count: u32,
        sample_delta: u32,
        sizes: &[u32],
        chunk_offset: u32,
        keyframes: bool,
    ) -> Vec<u8> {
        let time_box = full_box(
            *b"stts",
            0,
            0,
            &[
                1_u32.to_be_bytes(),
                sample_count.to_be_bytes(),
                sample_delta.to_be_bytes(),
            ]
            .concat(),
        );
        let chunk_map = full_box(
            *b"stsc",
            0,
            0,
            &[
                1_u32.to_be_bytes(),
                1_u32.to_be_bytes(),
                sample_count.to_be_bytes(),
                1_u32.to_be_bytes(),
            ]
            .concat(),
        );
        let mut size_body = Vec::with_capacity(8 + sizes.len() * 4);
        size_body.extend_from_slice(&0_u32.to_be_bytes());
        size_body.extend_from_slice(&sample_count.to_be_bytes());
        for &sz in sizes {
            size_body.extend_from_slice(&sz.to_be_bytes());
        }
        let size_box = full_box(*b"stsz", 0, 0, &size_body);
        let offset_box = full_box(
            *b"stco",
            0,
            0,
            &[1_u32.to_be_bytes(), chunk_offset.to_be_bytes()].concat(),
        );
        let mut children = vec![sample_desc, time_box];
        if keyframes {
            let mut sync_body = Vec::with_capacity(4 + (sample_count as usize) * 4);
            sync_body.extend_from_slice(&sample_count.to_be_bytes());
            for idx in 1..=sample_count {
                sync_body.extend_from_slice(&idx.to_be_bytes());
            }
            children.push(full_box(*b"stss", 0, 0, &sync_body));
        }
        children.extend([chunk_map, size_box, offset_box]);
        box_of(*b"stbl", &children.concat())
    }

    fn build_video_trak(
        width: u32,
        height: u32,
        sps: &[u8],
        pps: &[u8],
        sizes: &[u32],
        offset: u32,
    ) -> Vec<u8> {
        let mut avc_cfg = vec![1, 0x42, 0xc0, 0x1e, 0xff, 0xe1];
        avc_cfg.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        avc_cfg.extend_from_slice(sps);
        avc_cfg.push(1);
        avc_cfg.extend_from_slice(&(pps.len() as u16).to_be_bytes());
        avc_cfg.extend_from_slice(pps);
        let mut visual = vec![0_u8; 24];
        visual.extend_from_slice(&(width as u16).to_be_bytes());
        visual.extend_from_slice(&(height as u16).to_be_bytes());
        visual.extend_from_slice(&[0_u8; 50]);
        visual.extend_from_slice(&box_of(*b"avcC", &avc_cfg));
        let stsd = full_box(
            *b"stsd",
            0,
            0,
            &[1_u32.to_be_bytes().as_slice(), &box_of(*b"avc1", &visual)].concat(),
        );
        let count = sizes.len() as u32;
        let stbl = sample_tables(stsd, count, 90_000, sizes, offset, true);
        let mut mdhd = vec![0_u8; 8];
        mdhd.extend_from_slice(&90_000_u32.to_be_bytes());
        mdhd.extend_from_slice(&(count * 90_000).to_be_bytes());
        mdhd.extend_from_slice(&[0_u8; 4]);
        let hdlr = full_box(
            *b"hdlr",
            0,
            0,
            &[&[0_u8; 4][..], b"vide", &[0_u8; 12]].concat(),
        );
        let mdia = box_of(
            *b"mdia",
            &[
                full_box(*b"mdhd", 0, 0, &mdhd),
                hdlr,
                box_of(*b"minf", &stbl),
            ]
            .concat(),
        );
        box_of(*b"trak", &[tkhd(1, width, height), mdia].concat())
    }

    fn build_opus_trak(track_id: u32, lang: [u8; 3], size: u32, offset: u32) -> Vec<u8> {
        let mut dops = vec![0_u8, 2];
        dops.extend_from_slice(&312_u16.to_be_bytes());
        dops.extend_from_slice(&48_000_u32.to_be_bytes());
        dops.extend_from_slice(&0_i16.to_be_bytes());
        dops.push(0);
        let mut entry = vec![0_u8; 16];
        entry.extend_from_slice(&2_u16.to_be_bytes());
        entry.extend_from_slice(&16_u16.to_be_bytes());
        entry.extend_from_slice(&0_u32.to_be_bytes());
        entry.extend_from_slice(&(48_000_u32 << 16).to_be_bytes());
        entry.extend_from_slice(&box_of(*b"dOps", &dops));
        let stsd = full_box(
            *b"stsd",
            0,
            0,
            &[1_u32.to_be_bytes().as_slice(), &box_of(*b"Opus", &entry)].concat(),
        );
        let stbl = sample_tables(stsd, 1, 960, &[size], offset, false);
        let mut mdhd = vec![0_u8; 8];
        mdhd.extend_from_slice(&48_000_u32.to_be_bytes());
        mdhd.extend_from_slice(&960_u32.to_be_bytes());
        mdhd.extend_from_slice(&pack_iso639(lang).to_be_bytes());
        mdhd.extend_from_slice(&0_u16.to_be_bytes());
        let hdlr = full_box(
            *b"hdlr",
            0,
            0,
            &[&[0_u8; 4][..], b"soun", &[0_u8; 12]].concat(),
        );
        let mdia = box_of(
            *b"mdia",
            &[
                full_box(*b"mdhd", 0, 0, &mdhd),
                hdlr,
                box_of(*b"minf", &stbl),
            ]
            .concat(),
        );
        box_of(*b"trak", &[tkhd(track_id, 0, 0), mdia].concat())
    }

    /// Builds a valid H.264 MP4 (1 fps, `frames.len()` seconds) with optional Opus audio tracks.
    pub fn build_h264_mp4(
        width: u32,
        height: u32,
        annex_b_frames: &[Vec<u8>],
        audio_langs: &[[u8; 3]],
    ) -> Vec<u8> {
        let mut sps: Vec<u8> = Vec::new();
        let mut pps: Vec<u8> = Vec::new();
        let mut mdat_body = Vec::new();
        let mut video_sizes = Vec::with_capacity(annex_b_frames.len());
        for frame in annex_b_frames {
            let start = mdat_body.len();
            for unit in split_annex_b(frame) {
                match unit[0] & 0x1f {
                    7 if sps.is_empty() => sps = unit.to_vec(),
                    8 if pps.is_empty() => pps = unit.to_vec(),
                    _ => {
                        mdat_body.extend_from_slice(&(unit.len() as u32).to_be_bytes());
                        mdat_body.extend_from_slice(unit);
                    }
                }
            }
            video_sizes.push((mdat_body.len() - start) as u32);
        }
        let audio_sample = [0xf8_u8, 0xff, 0xfe];
        let audio_rel_offset = mdat_body.len() as u32;
        if !audio_langs.is_empty() {
            mdat_body.extend_from_slice(&audio_sample);
        }

        let ftyp = box_of(*b"ftyp", b"isom\0\0\x02\0isommp41");
        let mdat = box_of(*b"mdat", &mdat_body);
        let video_offset = (ftyp.len() + 8) as u32;
        let mut traks = vec![build_video_trak(
            width,
            height,
            &sps,
            &pps,
            &video_sizes,
            video_offset,
        )];
        for (idx, &lang) in audio_langs.iter().enumerate() {
            traks.push(build_opus_trak(
                2 + idx as u32,
                lang,
                audio_sample.len() as u32,
                video_offset + audio_rel_offset,
            ));
        }
        let moov = box_of(*b"moov", &traks.concat());
        [ftyp, mdat, moov].concat()
    }

    #[cfg(feature = "streaming")]
    pub fn build_ts_segment(pts_90k: u64, h264_annex_b: &[u8]) -> Vec<u8> {
        const PACKET_BYTES: usize = 188;
        const PAT_PID: u16 = 0x0000;
        const PMT_PID: u16 = 0x1000;
        const VIDEO_PID: u16 = 0x0100;

        fn packets(pid: u16, data: &[u8], counter: &mut u8) -> Vec<u8> {
            let mut out = Vec::new();
            for (idx, chunk) in data.chunks(PACKET_BYTES - 4).enumerate() {
                let start = if idx == 0 { 0x40 } else { 0 };
                let mut pkt = vec![0x47, start | (pid >> 8) as u8, pid as u8];
                let stuffing = PACKET_BYTES - 4 - chunk.len();
                if stuffing == 0 {
                    pkt.push(0x10 | *counter);
                } else {
                    pkt.push(0x30 | *counter);
                    pkt.push((stuffing - 1) as u8);
                    if stuffing > 1 {
                        pkt.push(0);
                        pkt.resize(pkt.len() + stuffing - 2, 0xff);
                    }
                }
                pkt.extend_from_slice(chunk);
                *counter = (*counter + 1) & 0x0f;
                out.extend_from_slice(&pkt);
            }
            out
        }

        fn section(table_id: u8, body: &[u8]) -> Vec<u8> {
            let length = body.len() + 5 + 4;
            let mut sec = vec![
                0,
                table_id,
                0xb0 | (length >> 8) as u8,
                length as u8,
                0,
                1,
                0xc1,
                0,
                0,
            ];
            sec.extend_from_slice(body);
            sec.extend_from_slice(&[0; 4]);
            sec
        }

        fn ts_pts(ticks: u64) -> [u8; 5] {
            let ticks = ticks % (1_u64 << 33);
            [
                (2 << 4) | (((ticks >> 30) as u8 & 0x07) << 1) | 1,
                (ticks >> 22) as u8,
                (((ticks >> 15) as u8) << 1) | 1,
                (ticks >> 7) as u8,
                ((ticks as u8) << 1) | 1,
            ]
        }

        let mut counters = [0_u8; 3];
        let pat = section(0x00, &[0, 1, 0xe0 | (PMT_PID >> 8) as u8, PMT_PID as u8]);
        let pmt = section(
            0x02,
            &[0xe1, 0x00, 0xf0, 0x00, 0x1b, 0xe1, 0x00, 0xf0, 0x00],
        );
        let mut pes = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5];
        pes.extend_from_slice(&ts_pts(pts_90k));
        pes.extend_from_slice(h264_annex_b);
        [
            packets(PAT_PID, &pat, &mut counters[0]),
            packets(PMT_PID, &pmt, &mut counters[1]),
            packets(VIDEO_PID, &pes, &mut counters[2]),
        ]
        .concat()
    }
}

#[cfg(feature = "streaming")]
mod loopback {
    use std::{
        collections::HashMap,
        io::{BufRead, BufReader, Write},
        net::{TcpListener, TcpStream},
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
        thread::{self, JoinHandle},
        time::Duration,
    };

    #[derive(Clone)]
    pub struct Route {
        pub status: u16,
        pub content_type: &'static str,
        pub body: Vec<u8>,
    }

    #[derive(Clone, Debug)]
    pub struct RecordedRequest {
        pub path: String,
        pub headers: HashMap<String, String>,
    }

    pub struct LoopbackServer {
        base_url: String,
        requests: Arc<Mutex<Vec<RecordedRequest>>>,
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl LoopbackServer {
        pub fn start(routes: HashMap<String, Route>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener binds");
            listener
                .set_nonblocking(true)
                .expect("nonblocking loopback listener");
            let port = listener.local_addr().expect("local addr").port();
            let routes = Arc::new(routes);
            let requests = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let stop_flag = Arc::clone(&stop);
            let req_log = Arc::clone(&requests);
            let handle = thread::spawn(move || {
                while !stop_flag.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let routes = Arc::clone(&routes);
                            let req_log = Arc::clone(&req_log);
                            thread::spawn(move || serve_connection(stream, &routes, &req_log));
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                base_url: format!("http://127.0.0.1:{port}"),
                requests,
                stop,
                handle: Some(handle),
            }
        }

        pub fn url(&self, path: &str) -> String {
            format!("{}{path}", self.base_url)
        }

        pub fn requests(&self) -> Vec<RecordedRequest> {
            self.requests.lock().expect("request log").clone()
        }
    }

    impl Drop for LoopbackServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn serve_connection(
        stream: TcpStream,
        routes: &HashMap<String, Route>,
        req_log: &Mutex<Vec<RecordedRequest>>,
    ) {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let Ok(mut writer) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
            return;
        }
        let path = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or("/")
            .to_owned();
        let mut headers = HashMap::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
            }
        }
        req_log.lock().expect("request log").push(RecordedRequest {
            path: path.clone(),
            headers: headers.clone(),
        });
        write_response(&mut writer, routes.get(&path), headers.get("range"));
    }

    fn write_response(
        writer: &mut TcpStream,
        route: Option<&Route>,
        range_header: Option<&String>,
    ) {
        let Some(route) = route else {
            let _ = writer.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            return;
        };
        if route.status != 200 {
            let resp = format!(
                "HTTP/1.1 {} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                route.status
            );
            let _ = writer.write_all(resp.as_bytes());
            return;
        }
        let total = route.body.len();
        if let Some((start, end)) = range_header.and_then(|h| parse_range(h, total)) {
            let slice = &route.body[start..=end];
            let head = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Type: {}\r\nAccept-Ranges: bytes\r\n\
                 Content-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n",
                route.content_type,
                slice.len()
            );
            let _ = writer.write_all(head.as_bytes());
            let _ = writer.write_all(slice);
            return;
        }
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nAccept-Ranges: bytes\r\n\
             Content-Length: {total}\r\nConnection: close\r\n\r\n",
            route.content_type
        );
        let _ = writer.write_all(head.as_bytes());
        let _ = writer.write_all(&route.body);
    }

    fn parse_range(header: &str, total: usize) -> Option<(usize, usize)> {
        let spec = header.strip_prefix("bytes=")?;
        let (start_str, end_str) = spec.split_once('-')?;
        let start: usize = start_str.parse().ok()?;
        if start >= total {
            return None;
        }
        let end = if end_str.is_empty() {
            total - 1
        } else {
            end_str.parse::<usize>().ok()?.min(total - 1)
        };
        (start <= end).then_some((start, end))
    }
}

#[derive(Clone)]
enum PlayerMsg {
    #[cfg(feature = "streaming")]
    Opened(Result<VideoPlayer, String>),
    Video(VideoEvent),
    State(Box<VideoState>),
}

struct PlayerApp {
    player: Option<VideoPlayer>,
    last_state: Option<VideoState>,
    events: Vec<VideoEvent>,
    #[cfg(feature = "streaming")]
    open_error: Option<String>,
}

impl PlayerApp {
    fn new(player: Option<VideoPlayer>) -> Self {
        Self {
            player,
            last_state: None,
            events: Vec::new(),
            #[cfg(feature = "streaming")]
            open_error: None,
        }
    }
}

impl App for PlayerApp {
    type Message = PlayerMsg;

    fn update(&mut self, message: PlayerMsg) {
        match message {
            #[cfg(feature = "streaming")]
            PlayerMsg::Opened(Ok(player)) => {
                self.last_state = Some(player.state());
                self.player = Some(player);
            }
            #[cfg(feature = "streaming")]
            PlayerMsg::Opened(Err(err)) => {
                self.open_error = Some(err);
            }
            PlayerMsg::Video(event) => {
                self.events.push(event);
                if let Some(player) = &self.player {
                    player.apply(event);
                }
            }
            PlayerMsg::State(state) => {
                self.last_state = Some(*state);
            }
        }
    }

    fn subscriptions(&self, _cx: &Context) -> Vec<Subscription<PlayerMsg>> {
        self.player
            .as_ref()
            .map(|p| p.updates().map(|s| PlayerMsg::State(Box::new(s))))
            .into_iter()
            .collect()
    }

    fn body(&self, _cx: &Context) -> Body<PlayerMsg> {
        let content = self.player.as_ref().map_or_else(
            || meridian_toolkit::label("Loading").into(),
            |p| video_player(p, PlayerMsg::Video),
        );
        Body::page(Page::new(content).title("Video"))
    }
}

fn wait_driver_until<C: App + 'static>(
    app: &mut AppDriver<C>,
    what: &str,
    mut pred: impl FnMut(&C) -> bool,
) {
    app.run_until(what, |driver| driver.with(&mut pred));
}

fn connect_async(bus: &Bus) -> zbus::Connection {
    zbus::block_on(
        zbus::connection::Builder::address(bus.address())
            .expect("valid bus address")
            .build(),
    )
    .expect("async bus connection")
}

fn get_dbus_prop<T: TryFrom<OwnedValue>>(
    client: &zbus::blocking::Connection,
    bus_name: &str,
    iface: &str,
    prop: &str,
) -> T {
    let reply = client
        .call_method(
            Some(bus_name),
            "/org/mpris/MediaPlayer2",
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(iface, prop),
        )
        .expect("D-Bus Get property");
    let val: OwnedValue = reply.body().deserialize().expect("OwnedValue");
    T::try_from(val).ok().expect("expected D-Bus property type")
}

fn set_dbus_prop<'a>(
    client: &zbus::blocking::Connection,
    bus_name: &str,
    iface: &str,
    prop: &str,
    value: impl Into<Value<'a>>,
) {
    client
        .call_method(
            Some(bus_name),
            "/org/mpris/MediaPlayer2",
            Some("org.freedesktop.DBus.Properties"),
            "Set",
            &(iface, prop, value.into()),
        )
        .expect("D-Bus Set property");
}

fn temp_h264_mp4(count: usize, audio_langs: &[[u8; 3]]) -> tempfile::NamedTempFile {
    let frames = fixtures::encode_h264_keyframes(64, 48, count);
    let mp4 = fixtures::build_h264_mp4(64, 48, &frames, audio_langs);
    let file = tempfile::NamedTempFile::new().expect("temp mp4");
    std::fs::write(file.path(), &mp4).expect("write mp4");
    file
}

#[test]
fn local_playback_volume_rate_audio_tracks_subtitles_and_controls() {
    let file = temp_h264_mp4(3, &[*b"eng", *b"jpn"]);
    let path = file.path().to_path_buf();

    let mut app = AppDriver::new(|sender| {
        let player = VideoPlayer::open(&path, sender.frame_sink()).expect("open local mp4");
        PlayerApp::new(Some(player))
    });

    let initial = app.with(|a| a.player.as_ref().expect("player").state());
    assert_eq!(initial.audio_tracks.len(), 2);
    assert_eq!(initial.active_audio_track, Some(0));
    assert!((initial.volume - 1.0).abs() < f32::EPSILON);
    assert!((initial.rate - 1.0).abs() < f32::EPSILON);
    assert!(!initial.muted);

    app.send(PlayerMsg::Video(VideoEvent::SetVolume(0.35)));
    app.send(PlayerMsg::Video(VideoEvent::ToggleMute));
    app.send(PlayerMsg::Video(VideoEvent::SetRate(1.5)));
    app.send(PlayerMsg::Video(VideoEvent::SelectAudioTrack(1)));
    wait_driver_until(&mut app, "audio track switch and mute", |a| {
        let st = a.player.as_ref().expect("player").state();
        st.muted && st.active_audio_track == Some(1)
    });
    let st = app.with(|a| a.player.as_ref().expect("player").state());
    assert!(
        (st.volume - 0.35).abs() < 1e-4,
        "volume stays independent of mute"
    );
    assert!((st.rate - 1.5).abs() < 1e-4);

    let vtt = "WEBVTT\n\n00:00:00.000 --> 00:00:03.000\nEnglish line\n";
    let srt = "1\n00:00:00,000 --> 00:00:03,000\nJapanese line\n";
    app.with(|a| {
        let player = a.player.as_ref().expect("player");
        assert_eq!(
            player
                .add_subtitles(vtt, "English", Some("en".to_owned()))
                .expect("vtt"),
            0
        );
        assert_eq!(
            player
                .add_subtitles(srt, "Japanese", Some("ja".to_owned()))
                .expect("srt"),
            1
        );
    });
    app.settle();
    assert!(
        app.shows("English line"),
        "active subtitle cue renders in view"
    );

    app.send(PlayerMsg::Video(VideoEvent::SelectSubtitleTrack(Some(1))));
    app.settle();
    assert!(app.shows("Japanese line"));

    app.send(PlayerMsg::Video(VideoEvent::SelectSubtitleTrack(None)));
    app.settle();
    assert!(!app.shows("Japanese line"));
}

#[test]
fn sleep_inhibition_uses_portal_and_falls_back_to_screensaver() {
    const PORTAL_INHIBIT_XML: &str = r#"<node><interface name="org.freedesktop.portal.Inhibit">
      <method name="Inhibit">
        <arg type="s" direction="in"/>
        <arg type="u" direction="in"/>
        <arg type="a{sv}" direction="in"/>
        <arg type="o" direction="out"/>
      </method>
    </interface></node>"#;
    const PORTAL_REQUEST_XML: &str = r#"<node><interface name="org.freedesktop.portal.Request">
      <method name="Close"/>
    </interface></node>"#;
    const SCREENSAVER_XML: &str = r#"<node><interface name="org.freedesktop.ScreenSaver">
      <method name="Inhibit">
        <arg type="s" direction="in"/>
        <arg type="s" direction="in"/>
        <arg type="u" direction="out"/>
      </method>
      <method name="UnInhibit">
        <arg type="u" direction="in"/>
      </method>
    </interface></node>"#;

    let file = temp_h264_mp4(3, &[]);
    let path = file.path().to_path_buf();

    // Primary portal path: acquire on play, release on pause, re-acquire, release on drop.
    let portal_dir = tempfile::tempdir().expect("portal bus dir");
    let portal_bus = Bus::start(portal_dir.path());
    let req_path = "/org/freedesktop/portal/desktop/request/test/1";
    let portal = Service::builder("org.freedesktop.portal.Desktop")
        .object(
            "/org/freedesktop/portal/desktop",
            PORTAL_INHIBIT_XML,
            move |call| {
                let (_window, flags, _opts): (String, u32, HashMap<String, OwnedValue>) =
                    call.args();
                assert_eq!(flags, 12);
                Ok(Reply::with(
                    OwnedObjectPath::try_from(req_path).expect("path"),
                ))
            },
        )
        .object(req_path, PORTAL_REQUEST_XML, |_| Ok(Reply::empty()))
        .start(portal_bus.address());

    {
        let app = AppDriver::new(|sender| {
            let player = VideoPlayer::open(&path, sender.frame_sink()).expect("open mp4");
            player.attach_inhibit_bus(connect_async(&portal_bus));
            PlayerApp::new(Some(player))
        });
        assert!(portal.calls_to("Inhibit").is_empty());

        app.with(|a| a.player.as_ref().expect("player").play());
        wait_until("portal Inhibit acquired", || {
            portal.calls_to("Inhibit").len() == 1
        });

        app.with(|a| a.player.as_ref().expect("player").pause());
        wait_until("portal Request.Close on pause", || {
            portal.calls_to("Close").len() == 1
        });

        app.with(|a| a.player.as_ref().expect("player").play());
        wait_until("portal Inhibit re-acquired", || {
            portal.calls_to("Inhibit").len() == 2
        });
    }
    wait_until("portal Request.Close on drop", || {
        portal.calls_to("Close").len() == 2
    });

    // Fallback ScreenSaver path when portal is absent.
    let ss_dir = tempfile::tempdir().expect("screensaver bus dir");
    let ss_bus = Bus::start(ss_dir.path());
    let screensaver = Service::builder("org.freedesktop.ScreenSaver")
        .object(
            "/org/freedesktop/ScreenSaver",
            SCREENSAVER_XML,
            |call| match call.method.as_str() {
                "Inhibit" => Ok(Reply::with(77_u32)),
                "UnInhibit" => {
                    let (cookie,): (u32,) = call.args();
                    assert_eq!(cookie, 77);
                    Ok(Reply::empty())
                }
                _ => Ok(Reply::empty()),
            },
        )
        .start(ss_bus.address());

    {
        let app = AppDriver::new(|sender| {
            let player = VideoPlayer::open(&path, sender.frame_sink()).expect("open mp4");
            player.attach_inhibit_bus(connect_async(&ss_bus));
            PlayerApp::new(Some(player))
        });
        app.with(|a| a.player.as_ref().expect("player").play());
        wait_until("ScreenSaver Inhibit", || {
            screensaver.calls_to("Inhibit").len() == 1
        });
    }
    wait_until("ScreenSaver UnInhibit on drop", || {
        screensaver.calls_to("UnInhibit").len() == 1
    });
}

fn call_mpris<B: serde::Serialize + zbus::zvariant::DynamicType>(
    client: &zbus::blocking::Connection,
    bus_name: &str,
    method: &str,
    body: &B,
) {
    client
        .call_method(
            Some(bus_name),
            "/org/mpris/MediaPlayer2",
            Some("org.mpris.MediaPlayer2.Player"),
            method,
            body,
        )
        .expect("MPRIS call");
}

#[test]
fn mpris_controls_video_player_over_dbus() {
    let file = temp_h264_mp4(4, &[]);
    let path = file.path().to_path_buf();

    let dir = tempfile::tempdir().expect("mpris bus dir");
    let bus = Bus::start(dir.path());
    let client = bus.connect();
    let root = "org.mpris.MediaPlayer2";
    let player_iface = "org.mpris.MediaPlayer2.Player";

    let bus_name = {
        let mut app = AppDriver::new(|sender| {
            let player = VideoPlayer::open(&path, sender.frame_sink()).expect("open mp4");
            player.attach_inhibit_bus(connect_async(&bus));
            player.set_metadata(
                VideoMetadata::new()
                    .title("Orbit")
                    .artist("Meridian Films")
                    .album("Shorts")
                    .art_url("https://example.invalid/orbit.jpg"),
            );
            PlayerApp::new(Some(player))
        });
        let bus_name = app.with(|a| {
            a.player.as_ref().expect("player").enable_mpris_on_bus(
                MprisIdentity::new("Reel", "org.meridian.Reel"),
                connect_async(&bus),
            )
        });
        wait_until("MPRIS name claimed", || bus.has_owner(&client, &bus_name));

        assert_eq!(
            get_dbus_prop::<String>(&client, &bus_name, root, "Identity"),
            "Reel"
        );
        assert_eq!(
            get_dbus_prop::<String>(&client, &bus_name, root, "DesktopEntry"),
            "org.meridian.Reel"
        );
        assert_eq!(
            get_dbus_prop::<String>(&client, &bus_name, player_iface, "PlaybackStatus"),
            "Paused"
        );

        let meta: HashMap<String, OwnedValue> =
            get_dbus_prop(&client, &bus_name, player_iface, "Metadata");
        assert_eq!(
            String::try_from(
                meta.get("xesam:title")
                    .expect("title")
                    .try_clone()
                    .expect("clone")
            )
            .expect("str"),
            "Orbit"
        );
        let track_id = OwnedObjectPath::try_from(
            meta.get("mpris:trackid")
                .expect("trackid")
                .try_clone()
                .expect("clone"),
        )
        .expect("track path");

        call_mpris(&client, &bus_name, "Play", &());
        wait_driver_until(&mut app, "player playing", |a| {
            a.player.as_ref().expect("player").state().playing
        });
        assert_eq!(
            get_dbus_prop::<String>(&client, &bus_name, player_iface, "PlaybackStatus"),
            "Playing"
        );

        call_mpris(&client, &bus_name, "PlayPause", &());
        wait_driver_until(&mut app, "player paused", |a| {
            !a.player.as_ref().expect("player").state().playing
        });

        call_mpris(
            &client,
            &bus_name,
            "SetPosition",
            &(track_id.as_ref(), 2_000_000_i64),
        );
        wait_driver_until(&mut app, "SetPosition seek", |a| {
            a.player.as_ref().expect("player").state().position >= Duration::from_secs(2)
        });
        call_mpris(&client, &bus_name, "Seek", &(1_000_000_i64,));
        wait_driver_until(&mut app, "relative Seek", |a| {
            a.player.as_ref().expect("player").state().position >= Duration::from_secs(3)
        });

        set_dbus_prop(&client, &bus_name, player_iface, "Volume", 0.45_f64);
        set_dbus_prop(&client, &bus_name, player_iface, "Rate", 1.25_f64);
        let st = app.with(|a| a.player.as_ref().expect("player").state());
        assert!((st.volume - 0.45).abs() < 1e-4);
        assert!((st.rate - 1.25).abs() < 1e-4);

        call_mpris(&client, &bus_name, "Stop", &());
        assert_eq!(
            get_dbus_prop::<String>(&client, &bus_name, player_iface, "PlaybackStatus"),
            "Stopped"
        );
        bus_name
    };

    wait_until("MPRIS name released on drop", || {
        !bus.has_owner(&client, &bus_name)
    });
}

#[cfg(feature = "streaming")]
fn start_http_mp4_server() -> loopback::LoopbackServer {
    let low_frames = fixtures::encode_h264_keyframes(64, 48, 3);
    let high_frames = fixtures::encode_h264_keyframes(128, 96, 3);
    let low_mp4 = fixtures::build_h264_mp4(64, 48, &low_frames, &[]);
    let high_mp4 = fixtures::build_h264_mp4(128, 96, &high_frames, &[]);
    let vtt = b"WEBVTT\n\n00:00:00.500 --> 00:00:02.500\nRemote subtitle cue\n".to_vec();
    let ok = |content_type, body| loopback::Route {
        status: 200,
        content_type,
        body,
    };
    loopback::LoopbackServer::start(HashMap::from([
        (
            "/broken.mp4".to_owned(),
            loopback::Route {
                status: 503,
                content_type: "video/mp4",
                body: Vec::new(),
            },
        ),
        ("/low.mp4".to_owned(), ok("video/mp4", low_mp4)),
        ("/high.mp4".to_owned(), ok("video/mp4", high_mp4)),
        ("/subs.vtt".to_owned(), ok("text/vtt", vtt)),
    ]))
}

#[cfg(feature = "streaming")]
fn assert_mirror_headers(reqs: &[loopback::RecordedRequest]) {
    assert!(
        reqs.iter().any(|r| r.path == "/broken.mp4"),
        "tried primary first"
    );
    let low_req = reqs
        .iter()
        .find(|r| r.path == "/low.mp4")
        .expect("fell back to mirror");
    assert_eq!(
        low_req.headers.get("user-agent").map(String::as_str),
        Some("ReelTest/1.0")
    );
    assert_eq!(
        low_req.headers.get("referer").map(String::as_str),
        Some("https://media.invalid/watch")
    );
    assert_eq!(
        low_req.headers.get("x-token").map(String::as_str),
        Some("abc123")
    );
}

#[cfg(feature = "streaming")]
#[test]
fn http_range_mp4_headers_mirrors_resume_seek_subtitles_and_quality_switch() {
    use meridian_toolkit::video::{QualityOption, StreamHeaders, StreamOptions, StreamSource};

    let server = start_http_mp4_server();
    let primary = server.url("/broken.mp4");
    let low_url = server.url("/low.mp4");
    let high_url = server.url("/high.mp4");
    let subs_url = server.url("/subs.vtt");
    let headers = StreamHeaders {
        user_agent: Some("ReelTest/1.0".to_owned()),
        referer: Some("https://media.invalid/watch".to_owned()),
        custom: vec![("X-Token".to_owned(), "abc123".to_owned())],
    };

    let mut app = AppDriver::new(|sender| {
        let sink = sender.frame_sink();
        let options = StreamOptions::new()
            .user_agent("ReelTest/1.0")
            .referer("https://media.invalid/watch")
            .header("X-Token", "abc123")
            .mirrors([low_url.clone()])
            .start_at(Duration::from_secs(1))
            .qualities(
                [
                    QualityOption::new("360p", low_url.clone()).resolution(64, 48),
                    QualityOption::new("720p", high_url.clone()).resolution(128, 96),
                ],
                0,
            );
        sender
            .spawn(async move {
                let opened = VideoPlayer::open_url(primary, options, sink)
                    .await
                    .map_err(|e| e.to_string());
                PlayerMsg::Opened(opened)
            })
            .detach();
        PlayerApp::new(None)
    });

    wait_driver_until(&mut app, "HTTP MP4 opened via mirror", |a| {
        assert!(a.open_error.is_none(), "open error: {:?}", a.open_error);
        a.player.is_some()
    });
    wait_driver_until(&mut app, "resume seek to 1s", |a| {
        let st = a.player.as_ref().expect("player").state();
        st.position >= Duration::from_millis(900) && !st.buffering
    });

    assert_mirror_headers(&server.requests());

    let sub_loaded = std::rc::Rc::new(std::cell::Cell::new(false));
    let sub_flag = std::rc::Rc::clone(&sub_loaded);
    let player_clone = app.with(|a| a.player.clone().expect("player"));
    meridian_loop::spawn(async move {
        let mut src = StreamSource::new(subs_url);
        src.headers = headers;
        player_clone
            .add_subtitle_url(src, "English", Some("en".to_owned()))
            .await
            .expect("fetch remote subtitles");
        sub_flag.set(true);
    });
    wait_driver_until(&mut app, "remote subtitles fetched", |_| sub_loaded.get());
    assert!(app.shows("Remote subtitle cue"));

    app.with(|a| {
        let p = a.player.as_ref().expect("player");
        p.play();
        p.select_quality(1);
    });
    wait_driver_until(&mut app, "quality swap to 720p", |a| {
        let st = a.player.as_ref().expect("player").state();
        st.active_quality == Some(1) && st.coded_size == (128, 96) && !st.buffering
    });
    let after = app.with(|a| a.player.as_ref().expect("player").state());
    assert!(after.error.is_none(), "unexpected error: {:?}", after.error);
    assert_eq!(after.subtitle_tracks.len(), 1);
    assert!(server.requests().iter().any(|r| r.path == "/high.mp4"));

    app.with(|a| {
        a.player
            .as_ref()
            .expect("player")
            .seek(Duration::from_secs(2));
    });
    wait_driver_until(&mut app, "seek to 2s", |a| {
        a.player.as_ref().expect("player").state().position >= Duration::from_secs(2)
    });
}

#[cfg(feature = "streaming")]
fn start_hls_server() -> loopback::LoopbackServer {
    let low_frames = fixtures::encode_h264_keyframes(64, 48, 3);
    let high_frames = fixtures::encode_h264_keyframes(128, 96, 3);
    let master = "\
#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=64x48,NAME=\"48p\"\n\
low.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=2000000,RESOLUTION=128x96,NAME=\"96p\"\n\
high.m3u8\n";
    let low_media = "\
#EXTM3U\n#EXT-X-TARGETDURATION:1\n\
#EXTINF:1.0,\nseg0.ts\n#EXTINF:1.0,\nseg1.ts\n#EXTINF:1.0,\nseg2.ts\n#EXT-X-ENDLIST\n";
    let high_media = "\
#EXTM3U\n#EXT-X-TARGETDURATION:1\n\
#EXTINF:1.0,\nhseg0.ts\n#EXTINF:1.0,\nhseg1.ts\n#EXTINF:1.0,\nhseg2.ts\n#EXT-X-ENDLIST\n";
    let ok = |content_type, body| loopback::Route {
        status: 200,
        content_type,
        body,
    };
    let mut routes = HashMap::from([
        (
            "/master.m3u8".to_owned(),
            ok("application/vnd.apple.mpegurl", master.as_bytes().to_vec()),
        ),
        (
            "/low.m3u8".to_owned(),
            ok(
                "application/vnd.apple.mpegurl",
                low_media.as_bytes().to_vec(),
            ),
        ),
        (
            "/high.m3u8".to_owned(),
            ok(
                "application/vnd.apple.mpegurl",
                high_media.as_bytes().to_vec(),
            ),
        ),
    ]);
    for idx in 0..3 {
        let pts = (idx as u64) * 90_000;
        routes.insert(
            format!("/seg{idx}.ts"),
            ok(
                "video/mp2t",
                fixtures::build_ts_segment(pts, &low_frames[idx]),
            ),
        );
        routes.insert(
            format!("/hseg{idx}.ts"),
            ok(
                "video/mp2t",
                fixtures::build_ts_segment(pts, &high_frames[idx]),
            ),
        );
    }
    loopback::LoopbackServer::start(routes)
}

#[cfg(feature = "streaming")]
#[test]
fn hls_mpegts_playback_seek_and_variant_switch() {
    use meridian_toolkit::video::StreamOptions;

    let server = start_hls_server();
    let master_url = server.url("/master.m3u8");

    let mut app = AppDriver::new(|sender| {
        let sink = sender.frame_sink();
        let options = StreamOptions::new().start_at(Duration::from_secs(1));
        sender
            .spawn(async move {
                let opened = VideoPlayer::open_url(master_url, options, sink)
                    .await
                    .map_err(|e| e.to_string());
                PlayerMsg::Opened(opened)
            })
            .detach();
        PlayerApp::new(None)
    });

    wait_driver_until(&mut app, "HLS stream opened", |a| {
        assert!(a.open_error.is_none(), "HLS open error: {:?}", a.open_error);
        a.player.is_some()
    });
    wait_driver_until(&mut app, "HLS first frame at resume position", |a| {
        let st = a.player.as_ref().expect("player").state();
        st.position >= Duration::from_millis(900) && !st.buffering
    });

    let st = app.with(|a| a.player.as_ref().expect("player").state());
    assert_eq!(st.qualities.len(), 2);
    assert_eq!(st.active_quality, Some(0));
    assert_eq!(st.duration, Duration::from_secs(3));
    assert!(st.error.is_none(), "HLS error: {:?}", st.error);

    app.with(|a| a.player.as_ref().expect("player").select_quality(1));
    wait_driver_until(&mut app, "HLS variant switched to 96p", |a| {
        let st = a.player.as_ref().expect("player").state();
        st.active_quality == Some(1) && st.coded_size == (128, 96) && !st.buffering
    });
    assert!(server.requests().iter().any(|r| r.path == "/high.m3u8"));

    app.with(|a| {
        a.player
            .as_ref()
            .expect("player")
            .seek(Duration::from_secs(2));
    });
    wait_until("HLS segment 2 fetched", || {
        server.requests().iter().any(|r| r.path == "/hseg2.ts")
    });
    wait_driver_until(&mut app, "HLS seek to 2s", |a| {
        let st = a.player.as_ref().expect("player").state();
        st.position >= Duration::from_secs(2) && !st.buffering
    });
}
