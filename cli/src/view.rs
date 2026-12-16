//! `unity-bridge lanes view`: one window with the live screens of up to four emulators and a status line per lane.
//!
//! The simplest robust technique, with nothing to install: the emulators run headless (`-no-window`, muted), this
//! command serves one page on 127.0.0.1 only, and the page pulls each lane's screen (`adb exec-out screencap -p`,
//! cached so several viewers cost the same) about twice a second, plus OUT/status.json that `suite run` writes every
//! second (scenario, row, step, PASS/FAIL counters, elapsed). A lane that is off shows "off". The page never takes
//! focus by itself; `--open` opens it once in the default browser.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Panel layout: `Row` (4x1, one row up to four lanes; best for portrait phones) or `TwoByTwo`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Grid {
    Row,
    TwoByTwo,
}

pub struct ViewCfg {
    pub grid: Grid,
    pub port: u16,
    /// lane name -> adb serial, in display order
    pub lanes: BTreeMap<String, String>,
    pub out: Option<PathBuf>,
    pub min_frame_ms: u64,
}

type Cache = Arc<Mutex<BTreeMap<String, (Instant, Vec<u8>)>>>;

/// Lanes from a plan (`--plan scenarios.json`, first four) or from `L1=emulator-5554,L2=...`.
pub fn parse_lanes(spec: &str) -> Result<BTreeMap<String, String>, String> {
    let mut m = BTreeMap::new();
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (k, v) = part.split_once('=').ok_or_else(|| format!("'{part}' is not LANE=SERIAL"))?;
        m.insert(k.trim().to_string(), v.trim().to_string());
    }
    if m.is_empty() || m.len() > 4 {
        return Err("give one to four lanes".into());
    }
    Ok(m)
}

/// Columns for n lanes: a single row (1, 2, 3, 4 columns), or with 2x2 two columns from three lanes on.
pub fn grid_cols(n: usize, grid: Grid) -> usize {
    match grid {
        Grid::Row => n.clamp(1, 4),
        Grid::TwoByTwo => n.clamp(1, 2),
    }
}

pub fn page(lanes: &BTreeMap<String, String>, grid: Grid) -> String {
    let names: Vec<String> = lanes.keys().cloned().collect();
    let cols = grid_cols(names.len(), grid);
    let panels: String = names.iter().map(|n| format!(
        "<div class=p><div class=s id=s_{n}>{n}: ...</div><div class=f><img id=i_{n} alt='' hidden><div class=ph id=o_{n}>offline</div></div></div>")).collect();
    format!(r#"<!DOCTYPE html><html><head><meta charset=utf-8><title>lanes</title><style>
body{{margin:0;background:#111;color:#ddd;font:13px -apple-system,Helvetica,sans-serif}}
.g{{display:grid;grid-template-columns:repeat({cols},1fr);gap:6px;padding:6px;height:calc(100vh - 12px)}}
.p{{display:flex;flex-direction:column;min-height:0;min-width:0}}
.s{{padding:3px 4px;white-space:normal;overflow-wrap:anywhere;line-height:1.25;min-height:2.5em;max-height:3.75em;overflow:hidden}}
[hidden]{{display:none!important}}.fail{{color:#f66}}.off{{color:#888}}.f{{flex:1;min-height:0;position:relative;background:#000}}
img{{position:absolute;inset:0;width:100%;height:100%;object-fit:contain}}
.ph{{position:absolute;inset:0;display:flex;align-items:center;justify-content:center;color:#666;font-size:18px;letter-spacing:.1em;text-transform:uppercase}}
</style></head><body><div class=g>{panels}</div><script>
const lanes={names:?};
function fmt(s){{s=Math.max(0,Math.round(s));return Math.floor(s/60)+'m'+String(s%60).padStart(2,'0')}}
function loop(n){{const i=document.getElementById('i_'+n),o=document.getElementById('o_'+n);const t=Date.now();
 const again=()=>setTimeout(()=>loop(n),Math.max(0,500-(Date.now()-t)));
 i.onload=()=>{{i.hidden=false;o.hidden=true;again()}};
 i.onerror=()=>{{i.hidden=true;o.hidden=false;again()}};i.src='/shot/'+n+'?t='+t}}
async function status(){{try{{const r=await fetch('/status');const d=await r.json();const now=Date.now()/1000;
 for(const n of lanes){{const e=document.getElementById('s_'+n);const l=(d.lanes||[]).find(x=>x.lane===n);
  if(!d.online[n]){{e.className='s off';e.textContent=n+' '+(d.serials[n]||'')+': off';continue}}
  if(!l){{e.className='s';e.textContent=n+' '+d.serials[n]+': online, no suite status';continue}}
  e.className='s'+(l.fail>0?' fail':'');
  e.textContent=n+'  '+(l.state||'')+'  PASS '+l.pass+' FAIL '+l.fail+'  '+fmt(now-l.started)+'  '+(l.scenario||'-')+'  '+(l.row||'')+'  '+(l.step||'').slice(0,60)}}
 }}catch(e){{}}setTimeout(status,1000)}}
lanes.forEach(loop);status();
</script></body></html>"#)
}

fn respond(mut s: TcpStream, code: &str, ctype: &str, body: &[u8]) {
    let head = format!("HTTP/1.1 {code}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", body.len());
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body);
}

fn online(serial: &str) -> bool {
    crate::device::adb(Some(serial), &["get-state"], 3.0).map(|s| s.contains("device")).unwrap_or(false)
}

/// The lane's current screen, at most one adb screencap per `min_ms` whatever the number of viewers.
fn frame(cache: &Cache, lane: &str, serial: &str, min_ms: u64) -> Option<Vec<u8>> {
    if let Some((t, b)) = cache.lock().unwrap().get(lane) {
        if t.elapsed() < Duration::from_millis(min_ms) {
            return Some(b.clone());
        }
    }
    let out = crate::device::adb_command().ok()?.args(["-s", serial, "exec-out", "screencap", "-p"]).stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null()).output().ok()?;
    if !out.status.success() || !out.stdout.starts_with(b"\x89PNG") {
        return None;
    }
    cache.lock().unwrap().insert(lane.to_string(), (Instant::now(), out.stdout.clone()));
    Some(out.stdout)
}

pub fn status_json(cfg: &ViewCfg) -> Value {
    let mut doc = cfg.out.as_ref().and_then(|o| std::fs::read_to_string(o.join("status.json")).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok()).unwrap_or_else(|| json!({"lanes": []}));
    doc["online"] = json!(cfg.lanes.iter().map(|(k, s)| (k.clone(), json!(online(s)))).collect::<serde_json::Map<_, _>>());
    doc["serials"] = json!(cfg.lanes);
    doc
}

fn handle(s: TcpStream, cfg: &ViewCfg, cache: &Cache, html: &str) {
    let mut line = String::new();
    if BufReader::new(&s).read_line(&mut line).is_err() {
        return;
    }
    let path = line.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("/").to_string();
    if path == "/" {
        return respond(s, "200 OK", "text/html; charset=utf-8", html.as_bytes());
    }
    if path == "/status" {
        return respond(s, "200 OK", "application/json", status_json(cfg).to_string().as_bytes());
    }
    if let Some(lane) = path.strip_prefix("/shot/") {
        if let Some(serial) = cfg.lanes.get(lane) {
            return match frame(cache, lane, serial, cfg.min_frame_ms) {
                Some(png) => respond(s, "200 OK", "image/png", &png),
                None => respond(s, "503 Service Unavailable", "text/plain", b"lane off"),
            };
        }
    }
    respond(s, "404 Not Found", "text/plain", b"not found")
}

/// Serves until killed. Loopback only: nothing is reachable from the network.
pub fn serve(cfg: ViewCfg, open: bool) -> i32 {
    let listener = match TcpListener::bind(("127.0.0.1", cfg.port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("lanes view: cannot listen on 127.0.0.1:{} ({e})", cfg.port);
            return 2;
        }
    };
    let url = format!("http://127.0.0.1:{}/", cfg.port);
    println!("lanes view: {url}  ({} lanes: {})", cfg.lanes.len(), cfg.lanes.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", "));
    if open {
        // macOS: -g opens it in the background, the browser does not come to the front
        let mut c = std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" });
        if cfg!(target_os = "macos") {
            c.arg("-g");
        }
        let _ = c.arg(&url).spawn();
    }
    let html = Arc::new(page(&cfg.lanes, cfg.grid));
    let cfg = Arc::new(cfg);
    let cache: Cache = Arc::new(Mutex::new(BTreeMap::new()));
    for s in listener.incoming().flatten() {
        let (cfg, cache, html) = (cfg.clone(), cache.clone(), html.clone());
        std::thread::spawn(move || handle(s, &cfg, &cache, &html));
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lanes_parse_and_limit() {
        let m = parse_lanes("L1=emulator-5554, L2=emulator-5556").unwrap();
        assert_eq!(m["L2"], "emulator-5556");
        assert!(parse_lanes("L1").is_err());
        assert!(parse_lanes("a=1,b=2,c=3,d=4,e=5").is_err());
    }

    #[test]
    fn page_has_one_panel_per_lane() {
        let m = parse_lanes("L1=a,L2=b,L3=c").unwrap();
        let p = page(&m, Grid::Row);
        assert_eq!(p.matches("<img id=i_").count(), 3);
        assert!(p.contains("repeat(3,1fr)"));
        // an offline lane shows a placeholder, never a broken image; the status line wraps instead of clipping
        assert_eq!(p.matches(">offline</div>").count(), 3);
        assert!(p.contains("i.hidden=true;o.hidden=false") && p.contains("[hidden]{display:none!important}"));
        assert!(p.contains("white-space:normal") && !p.contains("text-overflow:ellipsis"));
    }

    #[test]
    fn four_lanes_are_one_row_unless_2x2() {
        let m = parse_lanes("L1=a,L2=b,L3=c,L4=d").unwrap();
        assert!(page(&m, Grid::Row).contains("repeat(4,1fr)"));
        assert!(page(&m, Grid::TwoByTwo).contains("repeat(2,1fr)"));
        assert_eq!((grid_cols(1, Grid::Row), grid_cols(3, Grid::TwoByTwo)), (1, 2));
    }

    #[test]
    fn serves_page_and_status_without_devices() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let cfg = ViewCfg { port, lanes: parse_lanes("L1=emulator-59990").unwrap(), out: None, min_frame_ms: 500, grid: Grid::Row };
        let html = page(&cfg.lanes, cfg.grid);
        let cache: Cache = Arc::new(Mutex::new(BTreeMap::new()));
        let t = std::thread::spawn(move || {
            for _ in 0..2 {
                let (s, _) = listener.accept().unwrap();
                handle(s, &cfg, &cache, &html);
            }
        });
        let get = |path: &str| {
            let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
            c.write_all(format!("GET {path} HTTP/1.1\r\n\r\n").as_bytes()).unwrap();
            let mut b = String::new();
            let _ = std::io::Read::read_to_string(&mut c, &mut b);
            b
        };
        assert!(get("/").contains("<img id=i_L1"));
        let st = get("/status");
        assert!(st.contains("\"online\"") && st.contains("\"L1\":false"));
        t.join().unwrap();
    }
}
