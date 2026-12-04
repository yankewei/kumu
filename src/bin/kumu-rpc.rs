//! A tiny smoke client for the M0 remote bridge.
//!
//! ```sh
//! KUMU_REMOTE_PORT=9876 KUMU_REMOTE_TOKEN=dev cargo run
//! cargo run --bin kumu-rpc -- 'ws://127.0.0.1:9876/?token=dev' pane.list '{}'
//! cargo run --bin kumu-rpc -- 'ws://127.0.0.1:9876/?token=dev' pane.read '{"pane":1,"history":40}'
//! ```

use std::env;
use std::process;

use serde_json::Value;
use tungstenite::{Message, connect};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(url) = args.first() else {
        usage();
    };
    let method = args.get(1).cloned().unwrap_or_else(|| "pane.list".into());
    let params = args.get(2).cloned().unwrap_or_else(|| "{}".into());
    let params: Value = serde_json::from_str(&params).unwrap_or_else(|error| {
        eprintln!("params must be JSON: {error}");
        process::exit(2);
    });

    let (mut socket, _) = connect(url.as_str()).unwrap_or_else(|error| {
        eprintln!("connect {url}: {error}");
        process::exit(1);
    });
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    });
    socket
        .send(Message::Text(request.to_string().into()))
        .unwrap_or_else(|error| {
            eprintln!("send: {error}");
            process::exit(1);
        });

    loop {
        match socket.read() {
            Ok(Message::Text(text)) => {
                match serde_json::from_str::<Value>(text.as_str()) {
                    Ok(value) => {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&value).unwrap_or_default()
                        );
                    }
                    Err(error) => eprintln!("bad JSON from host: {error}\n{text}"),
                }
                break;
            }
            Ok(Message::Close(_)) => {
                eprintln!("host closed the connection");
                break;
            }
            Err(error) => {
                eprintln!("read: {error}");
                break;
            }
            Ok(_) => {}
        }
    }
}

fn usage() -> ! {
    eprintln!("usage: kumu-rpc <ws-url> [method] [json-params]");
    eprintln!("example: kumu-rpc 'ws://127.0.0.1:9876/?token=dev' pane.list '{{}}'");
    process::exit(2);
}
