// How the details panel shows a job's processes: a name, an icon, and one group per name.
use serde_json::{json, Value};

// `title` is a product or program name. Without one, the renderer translates `kind`.
struct Look {
    kind: &'static str,
    title: Option<String>,
    icon: &'static str,
}

const fn translated(kind: &'static str, icon: &'static str) -> Look {
    Look {
        kind,
        title: None,
        icon,
    }
}

fn named(kind: &'static str, title: &str, icon: &'static str) -> Look {
    Look {
        kind,
        title: Some(title.to_owned()),
        icon,
    }
}

// The program and its arguments. The program may be an unquoted path with spaces. procs.rs cuts the line,
// so a quote may never close.
fn split<'a>(cmd: &'a str, name: &str) -> (&'a str, Vec<String>) {
    let cmd = cmd.trim_start();
    let (program, rest) = if let Some(quoted) = cmd.strip_prefix('"') {
        quoted.split_once('"').unwrap_or((quoted, ""))
    } else {
        let lower = cmd.to_ascii_lowercase();
        let exe = name.to_ascii_lowercase();
        let end = ['\\', '/']
            .iter()
            .filter_map(|separator| {
                let tail = format!("{separator}{exe}");
                lower.find(&tail).map(|at| at + tail.len())
            })
            .find(|&end| lower[end..].is_empty() || lower[end..].starts_with(' '));
        cmd.split_at(end.unwrap_or_else(|| cmd.find(' ').unwrap_or(cmd.len())))
    };
    let mut args = Vec::new();
    let (mut arg, mut quoted, mut started) = (String::new(), false, false);
    for ch in rest.chars() {
        match ch {
            '"' => (quoted, started) = (!quoted, true),
            ' ' | '\t' if !quoted => {
                if std::mem::take(&mut started) {
                    args.push(std::mem::take(&mut arg));
                }
            }
            _ => {
                arg.push(ch);
                started = true;
            }
        }
    }
    if started {
        args.push(arg);
    }
    (program, args)
}

// The arguments from the script an interpreter runs on. `valued` flags take the next argument too, and
// after a `stop` flag there is no script.
fn script<'a>(args: &'a [String], valued: &[&str], stop: &[&str]) -> &'a [String] {
    let mut at = 0;
    while let Some(arg) = args.get(at) {
        if stop.contains(&arg.as_str()) {
            break;
        }
        if !arg.starts_with('-') {
            return &args[at..];
        }
        at += if valued.contains(&arg.as_str()) { 2 } else { 1 };
    }
    &[]
}

fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn is_mcp(word: &str) -> bool {
    let word = word.to_ascii_lowercase();
    word.contains("modelcontextprotocol")
        || word
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .any(|part| part == "mcp")
}

// Frugale's accounts server. With arguments after it, the same script is a hook or a command.
fn is_accounts(script: &[String]) -> bool {
    let [path] = script else { return false };
    let path = path.replace('\\', "/").to_ascii_lowercase();
    path.contains("frugal")
        && ["/accounts/server.py", "/accounts/server.js"]
            .iter()
            .any(|end| path.ends_with(end))
}

fn look(name: &str, cmd: &str) -> Look {
    let stem = match name
        .len()
        .checked_sub(4)
        .and_then(|at| name.get(at..).map(|end| (at, end)))
    {
        Some((at, end)) if end.eq_ignore_ascii_case(".exe") => &name[..at],
        _ => name,
    };
    let lower = stem.to_ascii_lowercase();
    let (program, args) = split(cmd, name);
    let mcp = translated("mcp", "plug");
    let accounts = translated("accounts-mcp", "key");
    let ros = translated("ros2", "network");

    if lower == "claude" {
        return named("claude", "Claude", "spark");
    }
    if lower != "node"
        && program
            .replace('\\', "/")
            .to_ascii_lowercase()
            .contains("/ms-playwright/")
    {
        return translated("playwright", "globe");
    }
    if lower == "ros2" || args.iter().any(|arg| arg == "--ros-args") {
        return ros;
    }
    match lower.as_str() {
        "cargo" | "rustc" | "link" => translated("rust-build", "package"),
        python if python == "py" || python.starts_with("python") => {
            let script = script(&args, &["-X", "-W"], &["-c", "-m"]);
            let Some(first) = script.first() else {
                let module = args
                    .iter()
                    .position(|arg| arg == "-m")
                    .and_then(|at| args.get(at + 1));
                return if module.is_some_and(|module| is_mcp(module)) {
                    mcp
                } else {
                    named("python", "Python", "braces")
                };
            };
            let file = file_name(first);
            if is_accounts(script) {
                accounts
            } else if file == "ros2" || file == "ros2-script.py" {
                ros
            } else if is_mcp(first) {
                mcp
            } else if file.ends_with(".py") || file.ends_with(".pyw") {
                translated("python-script", "braces")
            } else {
                named("python", "Python", "braces")
            }
        }
        "node" | "bun" | "deno" => {
            let valued = [
                "-r",
                "--require",
                "--import",
                "--loader",
                "--experimental-loader",
                "--conditions",
                "-C",
            ];
            let stop = ["-e", "--eval", "-p", "--print"];
            let mut script = script(&args, &valued, &stop);
            // `bun run x` and `deno run -A x`.
            if lower != "node"
                && script
                    .first()
                    .is_some_and(|word| word == "run" || word == "x")
            {
                script = self::script(&script[1..], &valued, &stop);
            }
            let npm = script.first().is_some_and(|path| {
                matches!(file_name(path).as_str(), "npm-cli.js" | "npx-cli.js")
            });
            let package = npm
                && script[1..]
                    .iter()
                    .any(|arg| !arg.starts_with('-') && is_mcp(arg));
            if is_accounts(script) {
                accounts
            } else if package || script.first().is_some_and(|path| is_mcp(path)) {
                mcp
            } else {
                named("node", if npm { "npm" } else { &lower }, "hexagon")
            }
        }
        "uv" | "uvx" if args.iter().any(|arg| !arg.starts_with('-') && is_mcp(arg)) => mcp,
        "powershell" | "pwsh" => named("powershell", "PowerShell", "sqterm"),
        "bash" | "sh" => named("shell", &lower, "terminal"),
        "cmd" | "conhost" => named("cmd", &lower, "terminal"),
        "git" | "gh" => named("git", &lower, "git"),
        "docker" => named("docker", "docker", "box"),
        "java" | "javaw" => named("java", "java", "braces"),
        "gradle" => named("java", "gradle", "braces"),
        "go" => named("go", "go", "braces"),
        "dotnet" => named("dotnet", "dotnet", "braces"),
        "ffmpeg" => named("ffmpeg", "ffmpeg", "record"),
        _ if is_mcp(&lower) => mcp,
        _ => named("other", stem, "cpu"),
    }
}

// Adds `kind`, `title`, `icon` and `can_end` to every process, and `groups`: one per name and list, with
// its pids and summed values. A group's GPU is unknown when any of its processes has none.
pub fn describe(mut data: Value) -> Value {
    // The job still lists a process that ended while something holds its handle; Windows no longer names it.
    if let Some(rows) = data["processes"].as_array_mut() {
        rows.retain(|row| row["name"] != "");
    }
    let mut groups: Vec<Value> = Vec::new();
    for row in data["processes"].as_array_mut().into_iter().flatten() {
        let name = row["name"].as_str().unwrap_or_default();
        let look = look(name, row["cmd"].as_str().unwrap_or_default());
        // Without a start time the kill cannot tell a reused pid apart, so there is nothing safe to end.
        let can_end = row["is_chat"] != true
            && !name.eq_ignore_ascii_case("claude.exe")
            && row["started_ms"].as_u64().is_some_and(|ms| ms > 0);
        row["kind"] = json!(look.kind);
        row["title"] = json!(look.title);
        row["icon"] = json!(look.icon);
        row["can_end"] = json!(can_end);
        let background = row["background"] == true;
        let at = groups.iter()
            .position(|group| group["background"] == background && group["kind"] == row["kind"] && group["title"] == row["title"])
            .unwrap_or_else(|| {
                groups.push(json!({"background": background, "kind": row["kind"], "title": row["title"], "icon": row["icon"],
                    "pids": [], "cpu_pct": 0.0, "ram_bytes": 0, "gpu_pct": 0.0}));
                groups.len() - 1
            });
        let group = &mut groups[at];
        if let Some(pids) = group["pids"].as_array_mut() {
            pids.push(row["pid"].clone());
        }
        group["cpu_pct"] = json!(
            group["cpu_pct"].as_f64().unwrap_or_default()
                + row["cpu_pct"].as_f64().unwrap_or_default()
        );
        group["ram_bytes"] = json!(group["ram_bytes"]
            .as_u64()
            .unwrap_or_default()
            .saturating_add(row["ram_bytes"].as_u64().unwrap_or_default()));
        match (
            group.get("gpu_pct").and_then(Value::as_f64),
            row["gpu_pct"].as_f64(),
        ) {
            (Some(sum), Some(pct)) => group["gpu_pct"] = json!(sum + pct),
            _ => {
                if let Some(group) = group.as_object_mut() {
                    group.remove("gpu_pct");
                }
            }
        }
    }
    data["groups"] = Value::Array(groups);
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(name: &str, cmd: &str) -> (&'static str, Option<String>) {
        let look = look(name, cmd);
        (look.kind, look.title)
    }

    fn kind(name: &str, cmd: &str) -> &'static str {
        shown(name, cmd).0
    }

    fn row(pid: u32, name: &str, background: bool, ram: u64, gpu: Option<f64>) -> Value {
        let mut row = json!({"pid": pid, "name": name, "cmd": name, "cpu_pct": 1.5, "ram_bytes": ram,
            "started_ms": 1000 + u64::from(pid), "is_chat": false, "background": background});
        if let Some(gpu) = gpu {
            row["gpu_pct"] = json!(gpu);
        }
        row
    }

    #[test]
    fn proc_names_and_icons_per_kind() {
        for (name, expected, title, icon) in [
            ("cargo.exe", "rust-build", None, "package"),
            ("rustc.exe", "rust-build", None, "package"),
            ("link.exe", "rust-build", None, "package"),
            ("claude.exe", "claude", Some("Claude"), "spark"),
            ("ros2.exe", "ros2", None, "network"),
            ("node.exe", "node", Some("node"), "hexagon"),
            ("bun.exe", "node", Some("bun"), "hexagon"),
            ("deno.exe", "node", Some("deno"), "hexagon"),
            ("powershell.exe", "powershell", Some("PowerShell"), "sqterm"),
            ("PWSH.EXE", "powershell", Some("PowerShell"), "sqterm"),
            ("bash.exe", "shell", Some("bash"), "terminal"),
            ("sh.exe", "shell", Some("sh"), "terminal"),
            ("cmd.exe", "cmd", Some("cmd"), "terminal"),
            ("conhost.exe", "cmd", Some("conhost"), "terminal"),
            ("git.exe", "git", Some("git"), "git"),
            ("gh.exe", "git", Some("gh"), "git"),
            ("docker.exe", "docker", Some("docker"), "box"),
            ("java.exe", "java", Some("java"), "braces"),
            ("gradle.exe", "java", Some("gradle"), "braces"),
            ("go.exe", "go", Some("go"), "braces"),
            ("dotnet.exe", "dotnet", Some("dotnet"), "braces"),
            ("ffmpeg.exe", "ffmpeg", Some("ffmpeg"), "record"),
        ] {
            let look = look(name, name);
            assert_eq!(
                (look.kind, look.title.as_deref(), look.icon),
                (expected, title, icon),
                "{name}"
            );
        }
    }

    #[test]
    fn proc_python_running_a_script_or_not() {
        assert_eq!(kind("python.exe", "python shot.py deck"), "python-script");
        assert_eq!(
            kind("python3.12.exe", "python3.12 -u -X utf8 tools\\shot.pyw"),
            "python-script"
        );
        assert_eq!(
            shown("python.exe", "python -c \"import mcp.py\""),
            ("python", Some("Python".into()))
        );
        assert_eq!(
            shown("python.exe", "python -m http.server"),
            ("python", Some("Python".into()))
        );
        assert_eq!(kind("python.exe", "python -m mcp_server_fetch"), "mcp");
        assert_eq!(
            kind(
                "python.exe",
                "python C:\\ros2\\Scripts\\ros2-script.py run demo talker"
            ),
            "ros2"
        );
        assert_eq!(
            kind("talker.exe", "talker.exe --ros-args -r __node:=talker"),
            "ros2"
        );
    }

    #[test]
    fn proc_mcp_servers_run_by_node_and_friends() {
        assert_eq!(kind("node.exe", "node C:\\app\\node_modules\\@modelcontextprotocol\\server-filesystem\\dist\\index.js C:\\docs"), "mcp");
        assert_eq!(
            kind("node.exe", "node --require ./hook.js ./tools/mcp/server.js"),
            "mcp"
        );
        assert_eq!(
            kind(
                "node.exe",
                "node C:\\nodejs\\node_modules\\npm\\bin\\npx-cli.js -y @playwright/mcp@latest"
            ),
            "mcp"
        );
        assert_eq!(kind("uvx.exe", "uvx mcp-server-git"), "mcp");
        assert_eq!(kind("linear-mcp.exe", "linear-mcp.exe"), "mcp");
        assert_eq!(
            shown(
                "node.exe",
                "node C:\\nodejs\\node_modules\\npm\\bin\\npm-cli.js run dev"
            ),
            ("node", Some("npm".into()))
        );
        assert_eq!(
            shown("node.exe", "node server.js --config mcp.json"),
            ("node", Some("node".into()))
        );
        assert_eq!(kind("node.exe", "node -e \"require('mcp')\""), "node");
        assert_eq!(kind("git.exe", "git log -- src/mcp.rs"), "git");
    }

    #[test]
    fn proc_accounts_server_but_not_its_hooks() {
        let server = "C:\\Users\\a\\.frugale\\plugins\\frugale\\1.2.0/accounts/server.py";
        assert_eq!(
            kind("python.exe", &format!("python {server}")),
            "accounts-mcp"
        );
        assert_eq!(
            kind("python.exe", &format!("python {server} hook-gate")),
            "python-script"
        );
        assert_eq!(
            kind(
                "node.exe",
                "node C:\\Users\\a\\.frugal-deck\\mcp\\accounts\\server.js"
            ),
            "accounts-mcp"
        );
        assert_eq!(
            kind("python.exe", "python C:\\shop\\accounts\\server.py"),
            "python-script"
        );
    }

    #[test]
    fn proc_unknown_exe_keeps_its_name() {
        let look = look("MyTool.exe", "MyTool.exe --serve");
        assert_eq!(
            (look.kind, look.title.as_deref(), look.icon),
            ("other", Some("MyTool"), "cpu")
        );
        assert_eq!(shown("é.ex", ""), ("other", Some("é.ex".into())));
        assert_eq!(shown("", ""), ("other", Some(String::new())));
    }

    #[test]
    fn proc_paths_with_spaces_and_quotes() {
        let playwright = "\"C:\\Users\\Jo Doe\\AppData\\Local\\ms-playwright\\chromium-1187\\chrome-win\\chrome.exe\" --headless";
        assert_eq!(kind("chrome.exe", playwright), "playwright");
        assert_eq!(
            kind(
                "chrome.exe",
                "chrome.exe --user-data-dir=C:\\tmp\\ms-playwright\\profile"
            ),
            "other"
        );
        assert_eq!(
            kind(
                "python.exe",
                "\"C:\\Program Files\\Python\\python.exe\" \"C:\\My Scripts\\do it.py\""
            ),
            "python-script"
        );
        assert_eq!(
            kind(
                "python.exe",
                "C:\\Program Files\\Python\\python.exe shot.py"
            ),
            "python-script"
        );
        assert_eq!(
            kind(
                "node.exe",
                "\"C:\\Program Files\\nodejs\\node.exe\" \"C:\\My Tools\\mcp\\server.js\""
            ),
            "mcp"
        );
        // A line cut before its closing quote.
        assert_eq!(
            kind("python.exe", "python \"C:\\My Scripts\\do it.py"),
            "python-script"
        );
    }

    #[test]
    fn proc_groups_by_name_and_list_with_sums() {
        let mut kept = row(3, "bash.exe", false, 30, Some(1.0));
        kept["is_chat"] = json!(true);
        let mut unstarted = row(4, "bash.exe", false, 40, Some(0.0));
        unstarted["started_ms"] = json!(0);
        let data = describe(
            json!({"processes": [row(1, "bash.exe", false, 10, Some(2.0)), row(2, "git.exe", false, 20, Some(0.0)), kept, unstarted,
            row(5, "bash.exe", true, 50, Some(4.0)), row(6, "claude.exe", false, 60, Some(0.0))], "totals": {"ram_bytes": 210}}),
        );
        let can_end: Vec<_> = data["processes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["can_end"] == true)
            .collect();
        assert_eq!(can_end, [true, true, false, false, true, false]);
        assert_eq!(data["processes"][0]["name"], "bash.exe");
        assert_eq!(data["totals"]["ram_bytes"], 210);
        assert_eq!(
            data["groups"][0],
            json!({"background": false, "kind": "shell", "title": "bash", "icon": "terminal",
            "pids": [1, 3, 4], "cpu_pct": 4.5, "ram_bytes": 80, "gpu_pct": 3.0})
        );
        assert_eq!(data["groups"][2]["background"], true);
        assert_eq!(data["groups"][2]["pids"], json!([5]));
        assert_eq!(data["groups"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn proc_ended_without_a_name_is_left_out() {
        let data = describe(
            json!({"processes": [row(1, "", true, 1, None), row(2, "git.exe", true, 1, None)]}),
        );
        assert_eq!(data["processes"].as_array().unwrap().len(), 1);
        assert_eq!(data["groups"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn proc_group_missing_gpu_has_no_sum() {
        let rows = [
            row(1, "git.exe", false, 1, Some(2.0)),
            row(2, "git.exe", false, 1, None),
            row(3, "git.exe", false, 1, Some(5.0)),
        ];
        let data = describe(json!({"processes": rows}));
        assert!(data["groups"][0].get("gpu_pct").is_none());
        assert_eq!(data["groups"][0]["ram_bytes"], 3);
        assert_eq!(describe(json!({"processes": []}))["groups"], json!([]));
    }
}
