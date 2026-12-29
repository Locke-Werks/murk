use murk_mcp::config::{self, Config};
use murk_mcp::{launch, relay, secret, server};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "murk-mcp: a chat-only MCP server for one IRC network

  murk-mcp serve            speak MCP on standard input and output
  murk-mcp set-password     store the account password in the system keyring
  murk-mcp forget-password  remove it
  murk-mcp set-token        store a token from claude setup-token, or an API key
  murk-mcp forget-token     remove it
  murk-mcp set-gif-key      store a GIPHY API key, for web.gifs
  murk-mcp forget-gif-key   remove it
  murk-mcp relay-login      sign in to the relay in web.relay, through the browser
  murk-mcp relay-logout     forget that sign-in
  murk-mcp agent            run Claude Code as the agent, with only the chat tools,
                            its notes and what [web] in the config switches on
  murk-mcp agent --print    show the command line and environment names, start nothing

  --config <path>           use another config file
  --version                 print the version

See docs/MCP.md.";

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("murk-mcp: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<u8, String> {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let (mut path, mut probe, mut print) = (config::default_path(), false, false);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" => path = PathBuf::from(args.next().ok_or("--config needs a path")?),
            "--probe" if command == "serve" => probe = true,
            "--print" if command == "agent" => print = true,
            other => return Err(format!("unknown argument {other}\n\n{USAGE}")),
        }
    }
    if matches!(command.as_str(), "" | "help" | "--help" | "-h") {
        println!("{USAGE}");
        return Ok(0);
    }
    if matches!(command.as_str(), "--version" | "-V") {
        println!("murk-mcp {}", env!("CARGO_PKG_VERSION"));
        return Ok(0);
    }
    let path = std::path::absolute(&path).map_err(|e| e.to_string())?;
    let load = || Config::load(&path);
    match command.as_str() {
        "serve" => {
            let cfg = load()?;
            let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
            rt.block_on(server::serve(cfg, path, probe));
            // The blocking stdin reader would otherwise hold the process open.
            rt.shutdown_background();
            Ok(0)
        }
        "set-password" => {
            let cfg = load()?;
            secret::store(&cfg, &path)?;
            eprintln!("stored for {} on {}", cfg.account, cfg.host);
            Ok(0)
        }
        "forget-password" => secret::forget(&load()?).map(|()| 0),
        "agent" if print => {
            let cfg = launch::settle(load()?);
            let claude = launch::find_claude(&cfg)?;
            let me = std::env::current_exe().map_err(|e| e.to_string())?;
            let l = launch::build(&cfg, &claude, &me, &path, false, std::env::vars_os());
            let env: Vec<&String> = l.env.iter().map(|(k, _)| k).collect();
            let v = serde_json::json!({
                "program": l.program, "args": l.args, "env": env, "cwd": l.cwd
            });
            println!("{}", serde_json::to_string_pretty(&v).unwrap());
            Ok(0)
        }
        "set-token" => {
            secret::store_token()?;
            eprintln!("stored");
            Ok(0)
        }
        "forget-token" => secret::forget_token().map(|()| 0),
        "set-gif-key" => {
            secret::store_gif_key()?;
            eprintln!("stored");
            Ok(0)
        }
        "forget-gif-key" => secret::forget_gif_key().map(|()| 0),
        "relay-login" => {
            let cfg = load()?;
            let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
            rt.block_on(relay::sign_in(&cfg, &path))?;
            eprintln!("signed in");
            Ok(0)
        }
        "relay-logout" => {
            let cfg = load()?;
            let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
            rt.block_on(relay::sign_out(&cfg, &path)).map(|()| 0)
        }
        "agent" => match launch::run(&launch::settle(load()?), &path)? {
            launch::Ended::Exited(code) => Ok(code as u8),
            launch::Ended::ByAgent => {
                eprintln!(
                    "murk-mcp: the agent ended its own session (EndConversation) and has left the channel. \
                     Someone may have provoked it. It is not restarted automatically; run murk-mcp agent to start again."
                );
                Ok(3)
            }
        },
        other => Err(format!("unknown command {other}\n\n{USAGE}")),
    }
}
