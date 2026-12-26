//! Sessions through hbbr, as two clients open them: both name the same session, then hbbr passes on all bytes.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::http::PATIENCE;
use crate::report::{Phase, Recorder};
use crate::setting;
use crate::watch::{RELAY, Watch, docker};

const LEAD: Duration = Duration::from_millis(500);
const RUNS: usize = 3;
const SESSIONS: usize = 100;
const STRANGERS: usize = 10;
/// Like a remote screen: 30 pictures of 10 KB each second, about 2.4 Mbit/s, and small input messages back.
const FRAMES_PER_SECOND: u32 = 30;
const PICTURE: usize = 10_000;
const INPUT: usize = 64;
const START_SECONDS: u32 = 5;
const FULL_SPEED: Duration = Duration::from_secs(15);
const FULL_SPEED_SESSIONS: [usize; 2] = [1, 20];
const BLOCK: usize = 64 * 1024;
const HELLO: u8 = 7;
const LAST: u32 = u32::MAX;

/// RendezvousMessage with a RequestRelay (field 18), of which only uuid (2) and licence_key (6) are set, behind
/// the length that the client puts before each message.
fn request(session: &str, key: &str) -> Vec<u8> {
    const UUID: u8 = (2 << 3) | 2;
    const LICENCE_KEY: u8 = (6 << 3) | 2;
    /// Field 18 with a length, as a number of two bytes.
    const REQUEST_RELAY: [u8; 2] = [0x92, 0x01];
    // Every length here is below 128, which takes one byte.
    let mut inner = vec![UUID, session.len() as u8];
    inner.extend(session.as_bytes());
    inner.extend([LICENCE_KEY, key.len() as u8]);
    inner.extend(key.as_bytes());
    let mut message = REQUEST_RELAY.to_vec();
    message.push(inner.len() as u8);
    message.extend(inner);
    let length = message.len() as u16;
    let mut framed = if length <= 0x3F {
        vec![(length as u8) << 2]
    } else {
        ((length << 2) | 1).to_le_bytes().to_vec()
    };
    framed.extend(message);
    framed
}

async fn within<T>(work: impl Future<Output = std::io::Result<T>>) -> Result<T, String> {
    match timeout(PATIENCE, work).await {
        Ok(result) => result.map_err(|error| format!("{:?}", error.kind())),
        Err(_) => Err("timeout".to_owned()),
    }
}

async fn join(host: &str, session: &str, key: &str) -> Result<TcpStream, String> {
    let mut stream = within(TcpStream::connect(host)).await?;
    // As both programs of the client do.
    stream.set_nodelay(true).map_err(|error| format!("{:?}", error.kind()))?;
    within(stream.write_all(&request(session, key))).await?;
    Ok(stream)
}

async fn greet(from: &mut TcpStream, to: &mut TcpStream) -> Result<(), String> {
    within(from.write_all(&[HELLO])).await?;
    if within(to.read_u8()).await? == HELLO {
        Ok(())
    } else {
        Err("wrong bytes".to_owned())
    }
}

/// Opens both sides and passes one byte each way, because hbbr itself does not say when the two are connected.
async fn open(host: &str, session: &str, key: &str) -> Result<(TcpStream, TcpStream), String> {
    let (first, second) = tokio::join!(join(host, session, key), join(host, session, key));
    let (mut first, mut second) = (first?, second?);
    greet(&mut second, &mut first).await?;
    greet(&mut first, &mut second).await?;
    Ok((first, second))
}

/// Without the right key nothing may pass.
async fn stranger(host: &str, session: &str) -> Result<(), String> {
    const KEY: &str = "not the key of this relay";
    let (first, second) = tokio::join!(join(host, session, KEY), join(host, session, KEY));
    let (mut first, mut second) = (first?, second?);
    match greet(&mut second, &mut first).await {
        Ok(()) => Err("a wrong key was accepted".to_owned()),
        Err(error) if error == "timeout" => Err(error),
        Err(_) => Ok(()),
    }
}

/// `size` bytes that only fit to this session and this place in it.
fn block(session: u32, number: u32, size: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(size);
    bytes.extend(session.to_be_bytes());
    bytes.extend(number.to_be_bytes());
    bytes.resize(size, (session ^ number) as u8);
    bytes
}

/// Sends one frame at each planned time. The next one is planned at its own time, also when this one is stuck.
async fn send_frames(
    mut to: OwnedWriteHalf,
    recorder: Arc<Recorder>,
    begin: Instant,
    session: u32,
    frames: u32,
    size: usize,
) -> Result<OwnedWriteHalf, String> {
    for number in 0..frames {
        let planned = frame_time(begin, session, number);
        sleep_until(planned).await;
        recorder.started(planned);
        within(to.write_all(&block(session, number, size))).await?;
    }
    Ok(to)
}

/// The sessions do not send at the same moment, as real ones do not.
fn frame_time(begin: Instant, session: u32, number: u32) -> Instant {
    let step = Duration::from_secs(1) / FRAMES_PER_SECOND;
    begin + step * number + step * (session % SESSIONS as u32) / SESSIONS as u32
}

async fn receive_frames(mut from: OwnedReadHalf, recorder: Arc<Recorder>, kind: &'static str, begin: Instant, session: u32, frames: u32, size: usize) {
    let mut bytes = vec![0; size];
    for number in 0..frames {
        let result = within(from.read_exact(&mut bytes)).await.and_then(|_| {
            let right = bytes == block(session, number, size);
            if right { Ok(()) } else { Err("wrong bytes".to_owned()) }
        });
        let failed = result.is_err();
        recorder.done(kind, frame_time(begin, session, number), number >= START_SECONDS * FRAMES_PER_SECOND, result);
        if failed {
            // Everything behind this frame is lost too.
            return;
        }
    }
}

async fn sessions(host: &str, key: &str, seconds: u32, broken: bool) -> anyhow::Result<Phase> {
    let recorder = Arc::new(Recorder::default());
    let watch = Watch::start(&[RELAY], None).await?;
    let planned = Instant::now() + LEAD;
    let mut opening = JoinSet::new();
    for number in 0..SESSIONS + STRANGERS {
        let (host, key, recorder) = (host.to_owned(), key.to_owned(), recorder.clone());
        opening.spawn(async move {
            sleep_until(planned).await;
            recorder.started(planned);
            let session = format!("synthetic-session-{number}");
            if number >= SESSIONS {
                recorder.done("wrong key", planned, true, stranger(&host, &session).await);
                return None;
            }
            match open(&host, &session, &key).await {
                Ok(pair) => {
                    recorder.done("open a session", planned, true, Ok(()));
                    Some((number as u32, pair))
                }
                Err(error) => {
                    recorder.done("open a session", planned, true, Err(error));
                    None
                }
            }
        });
    }
    let mut pairs = Vec::new();
    while let Some(done) = opening.join_next().await {
        pairs.extend(done?);
    }

    let frames = (START_SECONDS + seconds) * FRAMES_PER_SECOND;
    let begin = Instant::now() + LEAD;
    let mut receivers = JoinSet::new();
    let mut senders = JoinSet::new();
    for (session, (controlled, controller)) in pairs {
        let (input_in, picture_out) = controlled.into_split();
        let (picture_in, input_out) = controller.into_split();
        senders.spawn(send_frames(picture_out, recorder.clone(), begin, session, frames, PICTURE));
        senders.spawn(send_frames(input_out, recorder.clone(), begin, session, frames, INPUT));
        receivers.spawn(receive_frames(
            picture_in,
            recorder.clone(),
            "picture of 10 KB",
            begin,
            session,
            frames,
            PICTURE,
        ));
        receivers.spawn(receive_frames(input_in, recorder.clone(), "input of 64 bytes", begin, session, frames, INPUT));
    }
    if broken {
        sleep(Duration::from_secs(u64::from(START_SECONDS))).await;
        docker(&["restart", RELAY]).await?;
    }
    while let Some(done) = receivers.join_next().await {
        done?;
    }
    // The sending sides stay open until every frame has arrived.
    while let Some(done) = senders.join_next().await {
        if let Err(error) = done? {
            recorder.wrong("send", error);
        }
    }
    let resources = watch.stop().await?;
    let megabits = (SESSIONS * (PICTURE + INPUT) * 8) as f64 * f64::from(FRAMES_PER_SECOND) / 1_000_000.0;
    let notes = json!({ "sessions": SESSIONS, "megabits_per_second": megabits, "measured_seconds": seconds });
    Ok(Arc::into_inner(recorder)
        .context("a task still holds the samples")?
        .finish("d, sessions", resources, notes))
}

/// Sends as fast as the relay takes it. The last block, with the number `LAST`, says that nothing follows.
async fn flood(mut to: OwnedWriteHalf, session: u32, begin: Instant) -> Result<(u32, OwnedWriteHalf), String> {
    let mut number = 0;
    while begin.elapsed() < FULL_SPEED {
        within(to.write_all(&block(session, number, BLOCK))).await?;
        number += 1;
    }
    within(to.write_all(&block(session, LAST, BLOCK))).await?;
    Ok((number, to))
}

async fn drain(mut from: OwnedReadHalf, session: u32) -> Result<u32, String> {
    let mut bytes = vec![0; BLOCK];
    for number in 0.. {
        within(from.read_exact(&mut bytes)).await?;
        if bytes == block(session, LAST, BLOCK) {
            return Ok(number);
        }
        if bytes != block(session, number, BLOCK) {
            return Err("wrong bytes".to_owned());
        }
    }
    Err("no end".to_owned())
}

async fn full_speed(host: &str, key: &str, count: usize) -> anyhow::Result<Phase> {
    let recorder = Arc::new(Recorder::default());
    let watch = Watch::start(&[RELAY], None).await?;
    let begin = Instant::now();
    let mut running = JoinSet::new();
    for number in 0..count {
        let (host, key) = (host.to_owned(), key.to_owned());
        running.spawn(async move {
            let (first, second) = open(&host, &format!("synthetic-full-speed-{number}"), &key).await?;
            let (_first_in, out) = first.into_split();
            let (input, _second_out) = second.into_split();
            let (sent, received) = tokio::try_join!(flood(out, number as u32, begin), drain(input, number as u32))?;
            if sent.0 == received { Ok(received) } else { Err("lost blocks".to_owned()) }
        });
    }
    let mut blocks = 0;
    while let Some(done) = running.join_next().await {
        match done? {
            Ok(received) => blocks += u64::from(received),
            Err(error) => recorder.wrong("full speed", error),
        }
    }
    let seconds = begin.elapsed().as_secs_f64();
    let resources = watch.stop().await?;
    let notes = json!({ "sessions": count, "megabits_per_second": (blocks * BLOCK as u64 * 8) as f64 / 1_000_000.0 / seconds });
    let scenario = format!("d, full speed of {count}");
    Ok(Arc::into_inner(recorder)
        .context("a task still holds the samples")?
        .finish(&scenario, resources, notes))
}

pub async fn run(broken: bool) -> anyhow::Result<Vec<Phase>> {
    let (host, key) = (setting("LOAD_RELAY")?, setting("LOAD_RELAY_KEY")?);
    let seconds = setting("LOAD_SECONDS")?.parse().context("LOAD_SECONDS")?;
    if broken {
        return Ok(vec![sessions(&host, &key, seconds, true).await?]);
    }
    let mut phases = Vec::new();
    for _ in 0..RUNS {
        phases.push(sessions(&host, &key, seconds, false).await?);
        for count in FULL_SPEED_SESSIONS {
            phases.push(full_speed(&host, &key, count).await?);
        }
    }
    Ok(phases)
}
