// Fake hybrid engine executable source compiled by the Rust live tests with rustc.
// Copied as strata-poly(.exe) and llama-omni-server(.exe); behavior is chosen by the file name.
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process;
use std::thread;
use std::time::Duration;

fn fail(msg: &str) -> ! {
    eprintln!("[fake-hybrid] {msg}");
    process::exit(7);
}

fn main() {
    let name = env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    if name.starts_with("strata-poly") {
        run_poly();
    } else {
        run_server();
    }
}

fn run_poly() -> ! {
    let port = env::var("STRATA_HYBRID_PORT").unwrap_or_else(|_| fail("poly missing STRATA_HYBRID_PORT"));
    if env::var_os("PLINTH_POLY").is_some() {
        fail("poly must not inherit PLINTH_POLY");
    }
    if env::var("CUDA_VISIBLE_DEVICES").ok().as_deref() != Some("0") {
        fail("poly CUDA_VISIBLE_DEVICES must be 0");
    }
    if env::var("CUDA_DEVICE_ORDER").ok().as_deref() != Some("PCI_BUS_ID") {
        fail("poly CUDA_DEVICE_ORDER must be PCI_BUS_ID");
    }
    let temp = env::var("TEMP").unwrap_or_else(|_| fail("poly missing TEMP"));
    let temp_dir = Path::new(&temp);
    let _ = fs::create_dir_all(temp_dir);
    let _ = fs::write(temp_dir.join("fake_poly.pid"), process::id().to_string());
    eprintln!("[fake-poly] started pid={}", process::id());
    let case = temp.replace('\\', "/");
    if case.contains("case-poly-fail") {
        eprintln!("[fake-poly] simulated early failure");
        thread::sleep(Duration::from_millis(80));
        process::exit(3);
    }
    if case.contains("case-poly-noready") {
        eprintln!("[fake-poly] started but will never log listening");
        loop {
            thread::sleep(Duration::from_secs(30));
        }
    }
    if case.contains("case-slow-ready") {
        thread::sleep(Duration::from_millis(3000));
    } else {
        thread::sleep(Duration::from_millis(120));
    }
    let _ = fs::write(temp_dir.join("fake_poly_ready"), b"1");
    eprintln!("strata-poly hybrid: listening on 127.0.0.1:{port}");
    loop {
        thread::sleep(Duration::from_secs(30));
    }
}

fn run_server() -> ! {
    let args: Vec<String> = env::args().collect();
    let mut host = String::new();
    let mut port = 0u16;
    let mut model = String::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--host" if i + 1 < args.len() => {
                host = args[i + 1].clone();
                i += 2;
            }
            "--port" if i + 1 < args.len() => {
                port = args[i + 1].parse().unwrap_or_else(|_| fail("bad --port"));
                i += 2;
            }
            "-m" if i + 1 < args.len() => {
                model = args[i + 1].clone();
                i += 2;
            }
            _ => i += 1,
        }
    }
    if host != "127.0.0.1" || port == 0 || model.is_empty() {
        fail("server args must include --host 127.0.0.1 --port N -m model");
    }
    let temp = env::var("TEMP").unwrap_or_else(|_| fail("server missing TEMP"));
    let temp_dir = Path::new(&temp);
    let case_path = temp.replace('\\', "/");
    let pure_mode = case_path.contains("case-pure");
    if pure_mode {
        if env::var_os("PLINTH_POLY").is_some() {
            fail("pure llama.cpp server must not inherit PLINTH_POLY");
        }
    } else {
        if env::var("PLINTH_POLY").ok().as_deref() != Some("1") {
            fail("server missing PLINTH_POLY=1");
        }
        if env::var_os("STRATA_HYBRID_PORT").is_some() {
            fail("server must not inherit STRATA_HYBRID_PORT");
        }
        if env::var("PLINTH_POLY_PORT").is_err() {
            fail("server missing PLINTH_POLY_PORT");
        }
        if env::var("CUDA_VISIBLE_DEVICES").ok().as_deref() != Some("0") {
            fail("server CUDA_VISIBLE_DEVICES must be 0");
        }
        if env::var("CUDA_DEVICE_ORDER").ok().as_deref() != Some("PCI_BUS_ID") {
            fail("server CUDA_DEVICE_ORDER must be PCI_BUS_ID");
        }
        if !temp_dir.join("fake_poly_ready").is_file() {
            fail("server started before PolyStrata was ready");
        }
    }
    let _ = fs::write(temp_dir.join("fake_server.pid"), process::id().to_string());
    eprintln!("[fake-server] started pid={}", process::id());
    let case = temp.replace('\\', "/");
    if case.contains("case-server-exit") {
        eprintln!("[fake-server] simulated early exit");
        thread::sleep(Duration::from_millis(80));
        process::exit(5);
    }
    if case.contains("case-server-nolisten") {
        eprintln!("[fake-server] started but will not listen");
        loop {
            thread::sleep(Duration::from_secs(30));
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", port)).unwrap_or_else(|e| fail(&format!("bind failed: {e}")));
    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                thread::spawn(move || handle_conn(s));
            }
            Err(_) => thread::sleep(Duration::from_millis(20)),
        }
    }
    loop {
        thread::sleep(Duration::from_secs(30));
    }
}

fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn handle_conn(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 4096];
    let head_end;
    loop {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
        if let Some(pos) = find_headers_end(&buf) {
            head_end = pos;
            break;
        }
        if buf.len() > 128 * 1024 {
            return;
        }
    }
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.lines();
    let request = lines.next().unwrap_or("");
    let mut parts = request.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let mut headers: HashMap<String, String> = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
    }
    let temp = env::var("TEMP").unwrap_or_default();
    if path.starts_with("/health") {
        let case = temp.replace('\\', "/");
        if case.contains("case-health-fail") {
            respond(&mut stream, "503 Service Unavailable", "{\"status\":\"error\"}");
        } else {
            respond(&mut stream, "200 OK", "{\"engine\":\"comni\",\"status\":\"ok\"}");
        }
        return;
    }
    if path == "/v1/stream/omni_init" && method == "POST" {
        let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
        let mut body = buf[head_end..].to_vec();
        while body.len() < len {
            match stream.read(&mut tmp) {
                Ok(0) | Err(_) => break,
                Ok(n) => body.extend_from_slice(&tmp[..n]),
            }
        }
        let text = String::from_utf8_lossy(&body).to_string();
        let case = temp.replace('\\', "/");
        if case.contains("case-init-fail") {
            respond(&mut stream, "500 Internal Server Error", "{\"error\":{\"message\":\"omni_init failed\"}}");
            return;
        }
        let out_dir = text
            .split("\"output_dir\":\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("");
        let ok = text.contains("\"media_type\":2")
            && text.contains("\"duplex_mode\":true")
            && text.contains("\"use_tts\":true")
            && text.contains("\"fc_mode\":true")
            && text.contains("\"tts_gpu_layers\":100")
            && text.contains("\"token2wav_device\":\"gpu:0\"")
            && !out_dir.is_empty()
            && Path::new(out_dir).is_absolute();
        if !ok {
            respond(&mut stream, "500 Internal Server Error", "{\"error\":{\"message\":\"bad omni_init payload\"}}");
            return;
        }
        let _ = fs::write(Path::new(&temp).join("fake_init_ok"), b"1");
        respond(&mut stream, "200 OK", "{\"success\":true}");
        return;
    }
    if path == "/backend" {
        let key = match headers.get("sec-websocket-key") {
            Some(k) => k.clone(),
            None => {
                respond(&mut stream, "400 Bad Request", "{\"error\":\"missing key\"}");
                return;
            }
        };
        let accept = websocket_accept(&key);
        let response = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        if stream.write_all(response.as_bytes()).is_err() {
            return;
        }
        let _ = stream.flush();
        let mut pending = buf[head_end..].to_vec();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let mut sent_created = false;
        loop {
            let frame = match ws_read_frame(&mut stream, &mut pending) {
                Some(f) => f,
                None => break,
            };
            let (opcode, payload) = frame;
            if opcode == 0x8 {
                break;
            }
            if opcode == 0x9 {
                let _ = ws_write_frame(&mut stream, 0xA, &payload);
                continue;
            }
            if opcode == 0x1 {
                let text = String::from_utf8_lossy(&payload);
                if text.contains("\"session.init\"") {
                    let _ = fs::write(Path::new(&temp).join("fake_ws_init"), &payload);
                    if !sent_created {
                        let _ = ws_write_frame(&mut stream, 0x1, b"{\"type\":\"session.created\"}");
                        sent_created = true;
                        let _ = fs::write(Path::new(&temp).join("fake_ws_ready"), b"1");
                    }
                }
            }
        }
        return;
    }
    respond(&mut stream, "404 Not Found", "{\"error\":\"not found\"}");
}

fn find_headers_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

fn ws_read_frame(stream: &mut TcpStream, pending: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    let h = read_n(stream, pending, 2)?;
    let opcode = h[0] & 0x0f;
    let masked = h[1] & 0x80 != 0;
    let mut len = (h[1] & 0x7f) as usize;
    if len == 126 {
        let b = read_n(stream, pending, 2)?;
        len = u16::from_be_bytes([b[0], b[1]]) as usize;
    } else if len == 127 {
        let b = read_n(stream, pending, 8)?;
        len = u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as usize;
    }
    if len > 4 * 1024 * 1024 {
        return None;
    }
    let mask = if masked { Some(read_n(stream, pending, 4)?) } else { None };
    let mut payload = read_n(stream, pending, len)?;
    if let Some(m) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i % 4];
        }
    }
    Some((opcode, payload))
}

fn read_n(stream: &mut TcpStream, pending: &mut Vec<u8>, n: usize) -> Option<Vec<u8>> {
    while pending.len() < n {
        let mut tmp = [0u8; 4096];
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => return None,
            Ok(k) => pending.extend_from_slice(&tmp[..k]),
        }
    }
    let out: Vec<u8> = pending.drain(..n).collect();
    Some(out)
}

fn ws_write_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut frame = Vec::new();
    frame.push(0x80 | (opcode & 0x0f));
    if payload.len() <= 125 {
        frame.push(payload.len() as u8);
    } else if payload.len() <= 65535 {
        frame.push(126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        frame.push(127);
        frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(payload);
    stream.write_all(&frame)?;
    stream.flush()
}

fn websocket_accept(key: &str) -> String {
    let mut data = key.as_bytes().to_vec();
    data.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64(&sha1(&data))
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for i in 0..80 {
            let (f, k) = if i < 20 {
                ((b & c) | ((!b) & d), 0x5A827999u32)
            } else if i < 40 {
                (b ^ c ^ d, 0x6ED9EBA1u32)
            } else if i < 60 {
                ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32)
            } else {
                (b ^ c ^ d, 0xCA62C1D6u32)
            };
            let temp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(w[i]);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for i in 0..5 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    let mut i = 0;
    while i < data.len() {
        let a = data[i] as u32;
        let b = if i + 1 < data.len() { data[i + 1] as u32 } else { 0 };
        let c = if i + 2 < data.len() { data[i + 2] as u32 } else { 0 };
        let n = (a << 16) | (b << 8) | c;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        if i + 1 < data.len() {
            out.push(T[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < data.len() {
            out.push(T[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}
