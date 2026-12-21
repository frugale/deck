// Suggestions that need no model: keyword matching over catalogs, the stack of a folder, the limits for a PC and the MCP registry's replies.
// Nothing here spends tokens; the callers decide where the text comes from.

use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::Path;
use crate::procs::{Budget, BALANCED, LIGHT, PERFORMANCE};

// Words that say nothing about a plugin or a project, in the form `stem` leaves them.
const STOP: &[&str] = &[
    "a", "an", "and", "or", "the", "to", "for", "of", "in", "on", "with", "my", "me", "it", "is", "be", "do", "that", "this", "use", "used", "using",
    "want", "need", "help", "please", "can", "how", "from", "by", "at", "as", "into", "all", "new", "get", "make", "work", "some", "you", "your",
    "our", "we", "are", "was", "will", "should", "would", "so", "if", "not", "no", "but", "also", "any", "each", "via", "its", "have", "has",
    "plugin", "mcp", "server", "tool", "claude", "code", "ai", "agent", "official", "local", "remote",
];

// Plurals only: ies, sses and a trailing s, so "pull requests" and "pull request" meet.
fn stem(word: &str) -> String {
    if word.len() > 4 && word.ends_with("ies") { return format!("{}y", &word[..word.len() - 3]); }
    if word.len() > 4 && word.ends_with("sses") { return word[..word.len() - 2].to_owned(); }
    if word.len() > 3 && word.ends_with('s') && !word.ends_with("ss") && !word.ends_with("us") && !word.ends_with("is") { return word[..word.len() - 1].to_owned(); }
    word.to_owned()
}

// Lowercase stems in the order they first appear, without stop words.
pub fn term_list(text: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|word| word.chars().count() >= 2)
        .map(stem).filter(|word| !STOP.contains(&word.as_str()) && seen.insert(word.clone())).collect()
}

pub fn terms(text: &str) -> BTreeSet<String> { term_list(text).into_iter().collect() }

pub struct Entry {
    pub id: String,
    pub name: String,
    pub tags: Vec<String>,
    pub description: String,
}

pub struct Hit {
    pub id: String,
    pub score: u32,
    pub terms: Vec<String>,
}

// A term in the name or a tag counts 3, one in the description 1. Entries under `min` are left out; best first, then by id.
pub fn rank(entries: &[Entry], query: &BTreeSet<String>, min: u32) -> Vec<Hit> {
    let mut hits: Vec<Hit> = entries.iter().filter_map(|entry| {
        let strong = terms(&format!("{} {}", entry.name, entry.tags.join(" ")));
        let weak = terms(&entry.description);
        let mut hit = Hit { id: entry.id.clone(), score: 0, terms: Vec::new() };
        for term in query {
            let points = if strong.contains(term) { 3 } else if weak.contains(term) { 1 } else { continue };
            hit.score += points;
            hit.terms.push(term.clone());
        }
        (hit.score > 0 && hit.score >= min).then_some(hit)
    }).collect();
    hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
    hits
}

// File name (lowercase) to what it says about the project.
const MARKERS: &[(&str, &[&str])] = &[
    ("package.json", &["node", "npm", "javascript"]), ("tsconfig.json", &["typescript"]), ("cargo.toml", &["rust", "cargo"]),
    ("pyproject.toml", &["python"]), ("requirements.txt", &["python", "pip"]), ("setup.py", &["python"]), ("pipfile", &["python"]),
    ("go.mod", &["go", "golang"]), ("pom.xml", &["java", "maven"]), ("build.gradle", &["java", "gradle"]), ("build.gradle.kts", &["kotlin", "java", "gradle"]),
    ("dockerfile", &["docker", "container"]), ("docker-compose.yml", &["docker", "container"]), ("compose.yaml", &["docker", "container"]),
    ("plugin.yml", &["minecraft", "bukkit", "spigot", "paper"]), ("paper-plugin.yml", &["minecraft", "paper"]),
    ("gemfile", &["ruby"]), ("composer.json", &["php"]), ("pubspec.yaml", &["dart", "flutter"]), ("package.swift", &["swift"]),
    ("cmakelists.txt", &["cpp", "cmake"]), (".gitlab-ci.yml", &["gitlab", "ci"]), ("main.tf", &["terraform"]),
];
const EXTENSIONS: &[(&str, &[&str])] = &[(".csproj", &["dotnet", "csharp"]), (".sln", &["dotnet", "csharp"]), (".tf", &["terraform"])];
// Manifests whose dependencies say more: a name that appears in one adds its words.
const MANIFESTS: &[&str] = &["package.json", "cargo.toml", "pyproject.toml", "requirements.txt", "go.mod", "pom.xml", "build.gradle", "build.gradle.kts", "composer.json", "gemfile", "pubspec.yaml"];
const DEPENDENCIES: &[(&str, &[&str])] = &[
    ("react", &["react"]), ("vue", &["vue"]), ("svelte", &["svelte"]), ("angular", &["angular"]), ("next", &["next", "react"]), ("nuxt", &["nuxt", "vue"]),
    ("express", &["express"]), ("electron", &["electron"]), ("tauri", &["tauri"]), ("playwright", &["playwright"]), ("puppeteer", &["puppeteer"]),
    ("selenium", &["selenium"]), ("jest", &["jest"]), ("vitest", &["vitest"]), ("pytest", &["pytest"]), ("tailwindcss", &["tailwind", "css"]),
    ("prisma", &["prisma", "database"]), ("pg", &["postgres", "database"]), ("postgres", &["postgres", "database"]), ("psycopg2", &["postgres", "database"]),
    ("asyncpg", &["postgres", "database"]), ("sqlx", &["sql", "database"]), ("sqlite", &["sqlite", "database"]), ("rusqlite", &["sqlite", "database"]),
    ("mysql", &["mysql", "database"]), ("mongodb", &["mongodb", "database"]), ("mongoose", &["mongodb", "database"]), ("redis", &["redis"]),
    ("stripe", &["stripe"]), ("firebase", &["firebase"]), ("supabase", &["supabase"]), ("graphql", &["graphql"]), ("django", &["django"]),
    ("flask", &["flask"]), ("fastapi", &["fastapi"]), ("pandas", &["pandas", "data"]), ("numpy", &["numpy", "data"]), ("torch", &["pytorch"]),
    ("tensorflow", &["tensorflow"]), ("openai", &["openai"]), ("anthropic", &["anthropic"]), ("sentry", &["sentry"]), ("kubernetes", &["kubernetes"]),
];
const SKIP: &[&str] = &["node_modules", "target", "vendor", "dist", "build", "out"];

fn add(found: &mut BTreeSet<String>, words: &[&str]) { found.extend(terms(&words.join(" "))); }

fn dependencies(path: &Path, found: &mut BTreeSet<String>) {
    let mut text = String::new();
    // A manifest over 1 MB is a lock file or generated; the first MB still names the dependencies.
    if fs::File::open(path).and_then(|file| file.take(1 << 20).read_to_string(&mut text)).is_err() { return; }
    let words = terms(&text);
    for (name, adds) in DEPENDENCIES {
        if words.contains(&stem(name)) { add(found, adds); }
    }
}

// The folder and its direct subfolders (a monorepo keeps src-tauri/Cargo.toml one level down); never node_modules, target and the like.
fn scan(folder: &Path, depth: u32, found: &mut BTreeSet<String>) {
    let Ok(entries) = fs::read_dir(folder) else { return };
    let mut subfolders = Vec::new();
    for entry in entries.flatten().take(500) {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            if name == ".github" && fs::read_dir(path.join("workflows")).is_ok_and(|mut files| files.next().is_some()) { add(found, &["github", "actions", "ci"]); }
            if depth == 0 && !name.starts_with('.') && !SKIP.contains(&name.as_str()) { subfolders.push(path); }
            continue;
        }
        if let Some((_, words)) = MARKERS.iter().find(|(file, _)| *file == name).or_else(|| EXTENSIONS.iter().find(|(extension, _)| name.ends_with(*extension))) { add(found, words); }
        if MANIFESTS.contains(&name.as_str()) || name.ends_with(".csproj") { dependencies(&path, found); }
    }
    // Maven and Gradle projects keep a Minecraft plugin's descriptor under src/main/resources.
    for file in ["plugin.yml", "paper-plugin.yml"] {
        if folder.join("src/main/resources").join(file).is_file() { add(found, &["minecraft", "paper"]); }
    }
    subfolders.sort();
    for subfolder in subfolders.into_iter().take(40) { scan(&subfolder, 1, found); }
}

// The words that describe a folder's stack, from its files; match them with `rank`.
pub fn detect_stack(folder: &Path) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    scan(folder, 0, &mut found);
    found
}

fn registry_remote(server: &Value) -> Option<(&'static str, String)> {
    server["remotes"].as_array()?.iter().find_map(|remote| {
        let url = remote["url"].as_str().filter(|url| url.starts_with("https://") && !url.contains('{'))?;
        match remote["type"].as_str()? { "streamable-http" => Some(("http", url.to_owned())), "sse" => Some(("sse", url.to_owned())), _ => None }
    })
}

// The identifier ends up in a command line the person reads before adding it; a flag or a shell word never gets through.
fn safe_identifier(id: &str) -> bool {
    !id.is_empty() && id.len() <= 200 && !id.starts_with('-') && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '/' | '.' | '_' | '-'))
}

fn registry_package(server: &Value) -> Option<String> {
    server["packages"].as_array()?.iter().find_map(|package| {
        let id = package["identifier"].as_str().filter(|id| safe_identifier(id))?;
        if package["transport"]["type"].as_str().is_some_and(|kind| kind != "stdio") { return None; }
        match package["registryType"].as_str()? { "npm" => Some(format!("npx -y {id}")), "pypi" => Some(format!("uvx {id}")), _ => None }
    })
}

// A server name in the registry is reverse DNS, namespace/name; the form takes letters, digits, - and _.
fn registry_name(name: &str) -> String {
    name.rsplit('/').next().unwrap_or_default().chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '-' }).collect::<String>().trim_matches('-').chars().take(64).collect()
}

// The best server of a registry listing (`servers` of GET /v0.1/servers) for the words of a request, as the Add form takes it:
// {name, transport, target, note}. A server needs a name that matches and a remote or a package that can run.
pub fn registry_server(servers: &[Value], query: &[String]) -> Option<Value> {
    let mut best: Option<(u32, usize, Value)> = None;
    for item in servers {
        let server = item.get("server").unwrap_or(item);
        let full = server["name"].as_str().unwrap_or_default();
        let name = registry_name(full);
        let (transport, target) = match (registry_remote(server), registry_package(server)) {
            (Some((transport, url)), _) => (transport, url),
            (None, Some(command)) => ("stdio", command),
            _ => continue,
        };
        if name.is_empty() { continue; }
        let strong = terms(&name);
        let weak = terms(&format!("{} {}", full.rsplit_once('/').map_or("", |(namespace, _)| namespace), server["description"].as_str().unwrap_or_default()));
        let score: u32 = query.iter().map(|term| if strong.contains(term) { 3 } else if weak.contains(term) { 1 } else { 0 }).sum();
        // Without a hit on the name itself, a registry search that matched a namespace is not the server asked for.
        if !query.iter().any(|term| strong.contains(term)) { continue; }
        if best.as_ref().is_none_or(|(top, length, _)| score > *top || (score == *top && name.len() < *length)) {
            let needs: Vec<&str> = server["packages"].as_array().into_iter().flatten().flat_map(|package| package["environmentVariables"].as_array().into_iter().flatten())
                .filter(|variable| variable["isRequired"] == true).filter_map(|variable| variable["name"].as_str()).collect();
            let mut note = server["description"].as_str().unwrap_or_default().trim().to_owned();
            if transport == "stdio" && !needs.is_empty() { note = format!("{note} {}", crate::i18n::t("mcp.add.needs", &[("names", &needs.join(", "))])).trim().to_owned(); }
            let length = name.len();
            best = Some((score, length, json!({ "name": name, "transport": transport, "target": target, "note": note })));
        }
    }
    best.map(|(_, _, server)| server)
}

const GIB: f64 = 1_073_741_824.0;

// Limits for a PC from its cores, RAM, video memory and free disk: a preset by size, then the numbers the machine's weak spots change.
// The same shape the Performance settings take: {mode, custom, reason}; mode is custom when a number moved off its preset.
pub fn perf_rules(profile: &Value) -> Value {
    let cores = profile["cores"].as_u64().unwrap_or(0);
    let ram = profile["ram_bytes"].as_u64().unwrap_or(0) as f64 / GIB;
    let vram = profile["gpus"].as_array().into_iter().flatten().filter_map(|gpu| gpu["vram_bytes"].as_u64()).max().map(|bytes| bytes as f64 / GIB);
    let free = profile["disk_free_bytes"].as_u64().filter(|&bytes| bytes > 0).map(|bytes| bytes as f64 / GIB);
    // A size left at 0 is unknown, not small.
    let (mode, preset) = if (cores > 0 && cores <= 4) || (ram > 0.0 && ram < 8.0) { ("light", LIGHT) } else if cores >= 12 && ram >= 32.0 { ("performance", PERFORMANCE) } else { ("balanced", BALANCED) };
    let (threads, memory) = (cores.to_string(), format!("{ram:.0}"));
    let mut reason = crate::i18n::t(&format!("settings.performance.suggest.reason.{mode}"), &[("cores", &threads), ("ram", &memory)]);
    let mut budget: Budget = preset;
    if let Some(vram) = vram.filter(|vram| *vram < 4.0 && budget.gpu > 20) {
        budget.gpu = 20;
        reason = format!("{reason} {}", crate::i18n::t("settings.performance.suggest.reason.vram", &[("vram", &format!("{vram:.0}"))]));
    }
    if let Some(free) = free.filter(|free| *free < 20.0 && (budget.parallel == 0 || budget.parallel > 2)) {
        budget.parallel = 2;
        reason = format!("{reason} {}", crate::i18n::t("settings.performance.suggest.reason.disk", &[("free", &format!("{free:.0}"))]));
    }
    json!({ "mode": if budget == preset { mode } else { "custom" }, "custom": budget, "reason": reason })
}

// ---- Chat titles, join suggestions, and search filters by rules. ----

fn collapse(text: &str) -> String { text.split_whitespace().collect::<Vec<_>>().join(" ") }

pub fn path_parts(path: &str) -> Vec<&str> { path.split(|c| c == '/' || c == '\\').filter(|part| !part.is_empty()).collect() }

// Cuts at a word boundary at most `max` characters in, never inside a character.
fn cut_words(text: &str, max: usize) -> String {
    if text.chars().count() <= max { return text.to_owned(); }
    let head: String = text.chars().take(max).collect();
    let boundary = text.chars().nth(max).is_some_and(char::is_whitespace);
    let cut = if boundary { head.len() } else { head.rfind(char::is_whitespace).filter(|&at| head[..at].chars().count() >= max / 2).unwrap_or(head.len()) };
    head[..cut].trim_end_matches(|c: char| c.is_whitespace() || ",;:-.".contains(c)).to_owned()
}

// Removes `<tag ...>...</tag>` spans, to the end of the text when one never closes.
fn drop_blocks(text: &str, tag: &str) -> String {
    let (open, close) = (format!("<{tag}"), format!("</{tag}>"));
    let (mut out, mut rest) = (String::new(), text);
    while let Some(start) = rest.find(&open) {
        out.push_str(&rest[..start]);
        rest = rest[start..].find(&close).map_or("", |end| &rest[start + end + close.len()..]);
    }
    out + rest
}

fn drop_fences(text: &str) -> String {
    let mut inside = false;
    let mut kept = Vec::new();
    for line in text.lines() {
        if line.trim_start().starts_with("```") { inside = !inside; continue; }
        if !inside { kept.push(line); }
    }
    kept.join("\n")
}

fn drop_tags(line: &str) -> String {
    let (mut out, mut rest) = (String::new(), line);
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        match rest[start + 1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/').then(|| rest[start..].find('>')).flatten() {
            Some(end) => { out.push(' '); rest = &rest[start + end + 1..]; }
            None => { out.push('<'); rest = &rest[start + 1..]; }
        }
    }
    out + rest
}

// [text](url) reads text.
fn unlink(line: &str) -> String {
    let (mut out, mut rest) = (String::new(), line);
    while let Some(open) = rest.find('[') {
        let Some(mid) = rest[open..].find("](").map(|at| open + at) else { break };
        let Some(end) = rest[mid..].find(')').map(|at| mid + at) else { break };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..mid]);
        rest = &rest[end + 1..];
    }
    out + rest
}

// A path reads as its file name and a link as its host.
fn word_name(word: &str) -> String {
    let core = word.trim_matches(|c: char| "\"'()[]{}<>,;`".contains(c));
    if let Some(rest) = core.strip_prefix("https://").or_else(|| core.strip_prefix("http://")) {
        return rest.split(|c| c == '/' || c == '?' || c == '#').next().unwrap_or(rest).to_owned();
    }
    let slashes = core.matches(|c| c == '/' || c == '\\').count();
    let last = core.trim_end_matches(|c| c == '/' || c == '\\').rsplit(|c| c == '/' || c == '\\').next().unwrap_or(core);
    let rooted = core.starts_with(|c| c == '/' || c == '\\' || c == '~') || core.starts_with("./") || core.starts_with("../") || core.as_bytes().get(1) == Some(&b':');
    if slashes > 0 && !last.is_empty() && (rooted || core.contains('\\') || slashes >= 2 || last.contains('.')) { last.to_owned() } else { core.to_owned() }
}

fn clean_line(line: &str) -> String {
    let line = line.trim_start().trim_start_matches(|c| c == '#' || c == '>').trim_start();
    let line = match line.strip_prefix(|c| c == '-' || c == '*' || c == '+') { Some(rest) if rest.starts_with(' ') => rest.trim_start(), _ => line };
    let line = line.trim_start_matches(|c: char| c.is_ascii_digit()).strip_prefix(". ").map_or(line, str::trim_start);
    let line = unlink(&drop_tags(line)).replace(['*', '`', '~'], "");
    line.split_whitespace().map(word_name).map(|word| word.trim_matches('_').to_owned()).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

fn is_slash_command(text: &str) -> bool {
    let first = text.split_whitespace().next().unwrap_or("");
    first.len() > 1 && first.starts_with('/') && first[1..].chars().all(|c| c.is_alphanumeric() || c == ':' || c == '-' || c == '_') && first[1..].starts_with(char::is_alphabetic)
}

fn is_handoff(text: &str) -> bool {
    let line = |name: &str| text.lines().any(|line| { let line = line.trim_start().to_lowercase(); line.starts_with(name) && line.contains(':') });
    line("goal") && line("done")
}

// What the system writes as the person: commands, caveats, reminders, interrupted turns and tool tags.
const SYSTEM_PREFIXES: &[&str] = &[
    "caveat:", "[request interrupted", "this session is being continued", "base directory for this skill", "<command-", "<local-command", "<system-reminder",
    "<task-notification", "<ide_", "<bash-", "<user-prompt-submit-hook", "[image", "[pasted",
];

// The title a chat gets from its first real prompt: a slash command, a handoff, a system note and a pasted block are skipped,
// markdown goes, a path reads as its file name, and the cut falls at a word boundary about 60 characters in.
pub fn real_prompt(text: &str) -> Option<String> {
    let text = drop_fences(&drop_blocks(&drop_blocks(text, "pasted_content"), "system-reminder"));
    let trimmed = text.trim();
    let lower = trimmed.to_lowercase();
    if trimmed.is_empty() || SYSTEM_PREFIXES.iter().any(|prefix| lower.starts_with(prefix)) || is_slash_command(trimmed) || is_handoff(trimmed) { return None; }
    let title = cut_words(&trimmed.lines().map(clean_line).filter(|line| !line.is_empty()).collect::<Vec<_>>().join(" "), 60);
    (!title.is_empty()).then_some(title)
}

// A `{"type":"summary","summary":...}` line is already a title: kept whole up to 80 characters.
pub fn summary_title(summary: &str) -> Option<String> {
    let title = cut_words(&collapse(summary), 80);
    (!title.is_empty()).then_some(title)
}

pub struct Joined<'a> { pub cwd: &'a str, pub account: Option<&'a str>, pub started: &'a str, pub ended: &'a str }

fn same_folder(a: &str, b: &str) -> bool { path_parts(a).join("/").eq_ignore_ascii_case(&path_parts(b).join("/")) }

// The origin of a continued session among its possible ones: the candidates that ended before it began, then those in its folder,
// then those on its account when that is known, then the one that ended last. A tie for last leaves it to the person.
pub fn pick_join(child: &Joined, candidates: &[Joined]) -> Option<usize> {
    let mut left: Vec<usize> = (0..candidates.len()).filter(|&at| child.started.is_empty() || candidates[at].ended < child.started).collect();
    if left.is_empty() { return None; }
    let same: Vec<usize> = left.iter().copied().filter(|&at| same_folder(candidates[at].cwd, child.cwd)).collect();
    if !same.is_empty() { left = same; }
    if let Some(account) = child.account {
        let same: Vec<usize> = left.iter().copied().filter(|&at| candidates[at].account == Some(account)).collect();
        if !same.is_empty() { left = same; }
    }
    let last = left.iter().map(|&at| candidates[at].ended).max()?;
    let latest: Vec<usize> = left.into_iter().filter(|&at| candidates[at].ended == last).collect();
    (latest.len() == 1).then(|| latest[0])
}

// What a search box holds: words, and filters typed as key:value (a value with spaces goes in quotes).
#[derive(Debug, Default, PartialEq)]
pub struct Query {
    pub words: Vec<String>,
    pub folder: Vec<String>,
    pub account: Vec<String>,
    pub file: Vec<String>,
    pub tool: Vec<String>,
    pub before: Option<String>,
    pub after: Option<String>,
}

impl Query {
    pub fn has_filters(&self) -> bool {
        !(self.folder.is_empty() && self.account.is_empty() && self.file.is_empty() && self.tool.is_empty() && self.before.is_none() && self.after.is_none())
    }
}

pub fn valid_date(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 10 && b[4] == b'-' && b[7] == b'-' && text.chars().enumerate().all(|(at, c)| at == 4 || at == 7 || c.is_ascii_digit())
        && (1..=12).contains(&text[5..7].parse::<u32>().unwrap_or(0)) && (1..=31).contains(&text[8..10].parse::<u32>().unwrap_or(0))
}

// An empty value (a filter still being typed) is dropped; an unknown key or a bad date stays a word.
pub fn parse_query(text: &str) -> Query {
    let mut query = Query::default();
    let mut chars = text.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.peek().is_none() { break; }
        let mut token = String::new();
        let mut quoted = false;
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() && !quoted { break; }
            chars.next();
            if c == '"' { quoted = !quoted; } else { token.push(c); }
        }
        let Some((key, value)) = token.split_once(':') else { query.words.push(token); continue };
        let value = value.trim().to_owned();
        let key = key.to_lowercase();
        match key.as_str() {
            "folder" | "account" | "file" | "tool" if value.is_empty() => {}
            "folder" => query.folder.push(value),
            "account" => query.account.push(value),
            "file" => query.file.push(value),
            "tool" => query.tool.push(value),
            "before" | "after" if value.is_empty() => {}
            "before" | "after" if valid_date(&value) => { if key == "before" { query.before = Some(value) } else { query.after = Some(value) } }
            _ => query.words.push(token),
        }
    }
    query
}

fn edit_distance(a: &[char], b: &[char]) -> usize {
    let mut rows = vec![(0..=b.len()).collect::<Vec<usize>>()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (rows[i - 1][j] + 1).min(row[j - 1] + 1).min(rows[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] { best = best.min(rows[i - 2][j - 2] + 1); }
            row.push(best);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}

pub fn trigrams(word: &str) -> BTreeSet<String> {
    let padded: Vec<char> = format!("  {} ", word.to_lowercase()).chars().collect();
    padded.windows(3).map(|window| window.iter().collect()).collect()
}

// Words of an index like the typed one: inside it (a substring), a typo away (one letter wrong, missing, extra or swapped; two for
// long words), or sharing most of its trigrams. Closest first, at most `limit`.
pub fn similar_terms(word: &str, vocabulary: &[String], limit: usize) -> Vec<String> {
    let word = word.to_lowercase();
    let letters: Vec<char> = word.chars().collect();
    if letters.len() < 3 { return Vec::new(); }
    let allowed = if letters.len() >= 7 { 2 } else { 1 };
    let wanted = trigrams(&word);
    let mut found: Vec<(f64, &String)> = vocabulary.iter().filter_map(|term| {
        let lower = term.to_lowercase();
        if lower == word { return None; }
        if lower.contains(&word) { return Some((0.0, term)); }
        let other: Vec<char> = lower.chars().collect();
        if other.len().abs_diff(letters.len()) > allowed + 1 { return None; }
        let distance = edit_distance(&letters, &other);
        if distance <= allowed { return Some((distance as f64, term)); }
        let theirs = trigrams(&lower);
        let share = wanted.intersection(&theirs).count() as f64 / wanted.union(&theirs).count() as f64;
        (share >= 0.5).then_some((2.0 + (1.0 - share), term))
    }).collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.len().cmp(&b.1.len())).then_with(|| a.1.cmp(b.1)));
    found.into_iter().take(limit).map(|(_, term)| term.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!("frugal-suggest-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn file(&self, name: &str, text: &str) {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }
    impl Drop for TempDir { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

    fn entry(id: &str, tags: &[&str], description: &str) -> Entry {
        Entry { id: id.into(), name: id.split('@').next().unwrap().into(), tags: tags.iter().map(|tag| (*tag).into()).collect(), description: description.into() }
    }

    fn ids(hits: &[Hit]) -> Vec<&str> { hits.iter().map(|hit| hit.id.as_str()).collect() }

    #[test]
    fn terms_lowercase_stem_plurals_and_drop_stop_words() {
        assert_eq!(term_list("Review the Pull Requests, and Queries"), ["review", "pull", "request", "query"]);
        assert_eq!(terms("classes class glass bus"), BTreeSet::from(["bus", "class", "glass"].map(String::from)));
        assert_eq!(terms("A, I and the"), BTreeSet::new());
    }

    #[test]
    fn rank_weighs_name_and_tags_over_description() {
        let entries = [entry("figma@m", &["design"], "Read Figma files"), entry("review-bot@m", &["github"], "Review pull requests"), entry("other@m", &[], "Pull things")];
        let hits = rank(&entries, &terms("review pull requests, work with Figma"), 1);
        assert_eq!(ids(&hits), ["review-bot@m", "figma@m", "other@m"]);
        assert_eq!(hits[0].terms, ["pull", "request", "review"]);
        assert_eq!(ids(&rank(&entries, &terms("pull requests"), 3)), Vec::<&str>::new());
        assert_eq!(ids(&rank(&entries, &terms("FIGMA files"), 1)), ["figma@m"]);
        assert!(rank(&entries, &terms("kubernetes"), 1).is_empty());
        assert!(rank(&entries, &BTreeSet::new(), 0).is_empty());
    }

    #[test]
    fn detect_stack_reads_manifests_and_markers() {
        let rust = TempDir::new();
        rust.file("src-tauri/Cargo.toml", "[dependencies]\ntauri = \"2\"\nsqlx = \"0.8\"\n");
        rust.file("package.json", r#"{"dependencies": {"react": "^19", "@playwright/test": "1"}}"#);
        rust.file(".github/workflows/ci.yml", "on: push");
        rust.file("node_modules/left-pad/package.json", r#"{"name": "django"}"#);
        let stack = detect_stack(&rust.0);
        for word in ["rust", "cargo", "tauri", "sql", "database", "node", "react", "playwright", "github", "action", "ci"] { assert!(stack.contains(word), "{word} in {stack:?}"); }
        for word in ["django", "minecraft", "docker"] { assert!(!stack.contains(word), "{word} in {stack:?}"); }

        let other = TempDir::new();
        other.file("src/main/resources/plugin.yml", "name: Demo");
        other.file("pom.xml", "<project/>");
        other.file("Dockerfile", "FROM scratch");
        other.file("App.csproj", "<Project/>");
        other.file("requirements.txt", "Django==5\npandas\n");
        let stack = detect_stack(&other.0);
        for word in ["minecraft", "paper", "java", "maven", "docker", "dotnet", "csharp", "python", "django", "panda", "data"] { assert!(stack.contains(word), "{word} in {stack:?}"); }
        assert!(detect_stack(&other.0.join("missing")).is_empty());
        assert!(detect_stack(&TempDir::new().0).is_empty());
    }

    #[test]
    fn stack_and_notes_map_to_catalog_entries() {
        let project = TempDir::new();
        project.file("Cargo.toml", "[dependencies]\nserde = 1\n");
        project.file("plugin.yml", "main: a.B");
        let entries = [entry("rust-analyzer-lsp@m", &["lsp"], "Rust language server"), entry("paper-tools@m", &["minecraft"], "Plugins for servers"), entry("viewer@m", &[], "Open Figma files"), entry("go-lsp@m", &["go"], "Go language server")];
        let mut signals = detect_stack(&project.0);
        signals.extend(terms("Notes: we also open Figma designs"));
        assert_eq!(ids(&rank(&entries, &signals, 3)), ["paper-tools@m", "rust-analyzer-lsp@m"]);
        assert_eq!(ids(&rank(&entries, &signals, 1)), ["paper-tools@m", "rust-analyzer-lsp@m", "viewer@m"]);
    }

    #[test]
    fn registry_server_picks_a_named_match_that_can_run() {
        let servers: Vec<Value> = serde_json::from_str(r##"[
            {"server": {"name": "io.github.someone/github-huggingface-search", "description": "Trending repos", "remotes": [{"type": "streamable-http", "url": "https://example.com/mcp"}]}},
            {"server": {"name": "io.github.github/github-mcp-server", "description": "GitHub's official server", "remotes": [{"type": "streamable-http", "url": "https://api.example.com/mcp/"}]}},
            {"server": {"name": "io.github.someone/github-templated", "remotes": [{"type": "streamable-http", "url": "https://{tenant}.example.com/mcp"}]}},
            {"server": {"name": "com.acme/postgres", "description": "Postgres access", "packages": [{"registryType": "npm", "identifier": "@acme/postgres-mcp", "transport": {"type": "stdio"}, "environmentVariables": [{"name": "DATABASE_URL", "isRequired": true}, {"name": "LOG", "isRequired": false}]}]}},
            {"server": {"name": "com.acme/postgres-pip", "description": "Postgres", "packages": [{"registryType": "pypi", "identifier": "--evil", "transport": {"type": "stdio"}}]}},
            {"server": {"name": "com.acme/postgres-docker", "description": "Postgres", "packages": [{"registryType": "oci", "identifier": "acme/pg", "transport": {"type": "stdio"}}]}}
        ]"##).unwrap();
        let query = |text: &str| term_list(text);
        let github = registry_server(&servers, &query("GitHub's official server")).unwrap();
        assert_eq!((github["name"].as_str(), github["transport"].as_str(), github["target"].as_str()), (Some("github-mcp-server"), Some("http"), Some("https://api.example.com/mcp/")));
        assert_eq!(github["note"], "GitHub's official server");
        let postgres = registry_server(&servers, &query("a local Postgres")).unwrap();
        assert_eq!((postgres["name"].as_str(), postgres["transport"].as_str(), postgres["target"].as_str()), (Some("postgres"), Some("stdio"), Some("npx -y @acme/postgres-mcp")));
        assert!(postgres["note"].as_str().unwrap().starts_with("Postgres access"), "{postgres}");
        assert!(postgres["note"].as_str().unwrap().contains("DATABASE_URL") && !postgres["note"].as_str().unwrap().contains("LOG"));
        assert!(registry_server(&servers, &query("kubernetes")).is_none());
        assert!(registry_server(&servers[4..], &query("postgres")).is_none());
        assert!(registry_server(&[], &query("github")).is_none());
        assert_eq!(registry_name("com.acme/My Server!"), "My-Server");
    }

    fn profile(cores: u64, ram: u64, vram: Option<u64>, free: Option<u64>) -> Value {
        json!({ "cores": cores, "ram_bytes": ram << 30, "gpus": vram.map(|vram| json!({ "name": "GPU", "vram_bytes": vram << 30 })).into_iter().collect::<Vec<_>>(), "disk_free_bytes": free.map(|free| free << 30) })
    }

    #[test]
    fn perf_rules_pick_a_preset_by_size_then_adjust() {
        let budget = |suggestion: &Value| ["cpu", "ram", "gpu", "parallel"].map(|key| suggestion["custom"][key].as_i64().unwrap());
        let cases = [
            (profile(4, 32, None, None), "light", [10, 10, 0, 1]),
            (profile(16, 6, None, None), "light", [10, 10, 0, 1]),
            (profile(8, 16, Some(8), Some(500)), "balanced", [40, 40, 30, 3]),
            (profile(16, 64, Some(12), Some(500)), "performance", [90, 85, 90, 0]),
            (profile(16, 64, Some(2), Some(500)), "custom", [90, 85, 20, 0]),
            (profile(16, 64, Some(12), Some(10)), "custom", [90, 85, 90, 2]),
            (profile(8, 16, None, Some(10)), "custom", [40, 40, 30, 2]),
            (profile(8, 16, Some(2), Some(10)), "custom", [40, 40, 20, 2]),
            (json!({ "cores": 8, "ram_bytes": 0, "gpus": [] }), "balanced", [40, 40, 30, 3]),
        ];
        for (input, mode, numbers) in cases {
            let suggestion = perf_rules(&input);
            assert_eq!((suggestion["mode"].as_str().unwrap(), budget(&suggestion)), (mode, numbers), "{input}");
            assert!(!suggestion["reason"].as_str().unwrap().trim().is_empty());
        }
        assert!(perf_rules(&profile(16, 64, Some(2), Some(10)))["reason"].as_str().unwrap().contains("10"));
        assert!(perf_rules(&json!({}))["custom"]["cpu"].is_number());
    }

    #[test]
    fn real_prompt_skips_commands_and_boilerplate() {
        for text in ["/frugal:frugal fix the login", "/frugale:frugale fix the login", "<command-name>/clear</command-name>", "Caveat: The messages below were generated", "[Request interrupted by user]",
            "<local-command-stdout>ok</local-command-stdout>", "This session is being continued from a previous conversation", "   ",
            "<pasted_content id=\"1\">lots of text</pasted_content>", "Goal: ship it\nDone: the parser\nPending: tests", "```\ncode only\n```"] {
            assert_eq!(real_prompt(text), None, "{text}");
        }
        assert_eq!(real_prompt("/src/app.js crashes on load").as_deref(), Some("app.js crashes on load"));
    }

    #[test]
    fn real_prompt_cleans_markdown_and_paths() {
        assert_eq!(real_prompt("## Fix the **login** bug in `auth`").as_deref(), Some("Fix the login bug in auth"));
        assert_eq!(real_prompt("- see [the docs](https://example.com/docs) please").as_deref(), Some("see the docs please"));
        assert_eq!(real_prompt("look at C:\\work\\deck\\src\\index.rs and ./src/app.js, then https://github.com/a/b/issues/1").as_deref(),
            Some("look at index.rs and app.js then github.com"));
        assert_eq!(real_prompt("choose and/or TCP/IP").as_deref(), Some("choose and/or TCP/IP"));
        assert_eq!(real_prompt("<system-reminder>x</system-reminder>\nrename the button").as_deref(), Some("rename the button"));
        assert_eq!(real_prompt("1. first\n2. second").as_deref(), Some("first second"));
        assert_eq!(real_prompt("see this\n<pasted_content>\nstack trace\n</pasted_content>").as_deref(), Some("see this"));
    }

    #[test]
    fn real_prompt_cuts_at_a_word_boundary() {
        let title = real_prompt("make the sidebar remember which workspaces are open between restarts of the app and keep scroll").unwrap();
        assert_eq!(title, "make the sidebar remember which workspaces are open between");
        assert!(title.chars().count() <= 60);
        assert_eq!(real_prompt(&"x".repeat(100)).unwrap().chars().count(), 60);
        assert_eq!(real_prompt(&"é".repeat(100)).unwrap().chars().count(), 60);
        assert_eq!(summary_title("  A   short\nsummary ").as_deref(), Some("A short summary"));
        assert_eq!(summary_title("  "), None);
    }

    fn joined<'a>(cwd: &'a str, account: Option<&'a str>, started: &'a str, ended: &'a str) -> Joined<'a> { Joined { cwd, account, started, ended } }

    #[test]
    fn pick_join_prefers_folder_account_and_latest_end() {
        let child = joined("C:\\work\\deck", Some("a"), "2026-11-05T10:00:00Z", "2026-11-05T12:00:00Z");
        let candidates = [
            joined("C:\\work\\other", Some("a"), "2026-11-01T00:00:00Z", "2026-11-04T09:00:00Z"),
            joined("c:/work/deck/", Some("b"), "2026-11-01T00:00:00Z", "2026-11-04T10:00:00Z"),
            joined("C:\\work\\deck", Some("a"), "2026-11-01T00:00:00Z", "2026-11-03T10:00:00Z"),
            joined("C:\\work\\deck", Some("a"), "2026-11-01T00:00:00Z", "2026-11-04T08:00:00Z"),
            joined("C:\\work\\deck", Some("a"), "2026-11-06T00:00:00Z", "2026-11-06T09:00:00Z"),
        ];
        assert_eq!(pick_join(&child, &candidates), Some(3));
        assert_eq!(pick_join(&child, &candidates[..2]), Some(1));
        let tie = [joined("x", None, "", "2026-11-04T08:00:00Z"), joined("x", None, "", "2026-11-04T08:00:00Z")];
        assert_eq!(pick_join(&child, &tie), None);
        assert_eq!(pick_join(&child, &[]), None);
        assert_eq!(pick_join(&child, &candidates[4..]), None);
        let unknown = joined("C:\\work\\deck", None, "2026-11-05T10:00:00Z", "");
        assert_eq!(pick_join(&unknown, &candidates[2..4]), Some(1));
    }

    #[test]
    fn parse_query_splits_words_and_filters() {
        let query = parse_query("login  folder:deck Account:\"main acct\" file:src/app.js tool:Bash before:2026-12-01 after:2026-11-01 \"two words\"");
        assert_eq!(query, Query {
            words: vec!["login".into(), "two words".into()], folder: vec!["deck".into()], account: vec!["main acct".into()], file: vec!["src/app.js".into()],
            tool: vec!["Bash".into()], before: Some("2026-12-01".into()), after: Some("2026-11-01".into()),
        });
        assert!(query.has_filters());
        assert!(!parse_query("just words").has_filters());
        assert_eq!(parse_query("   "), Query::default());
        assert_eq!(parse_query("folder: tool:").words, Vec::<String>::new());
        assert!(!parse_query("folder: tool:").has_filters());
        assert_eq!(parse_query("before:2026-13-01 after:soon note:x http://a.b").words, ["before:2026-13-01", "after:soon", "note:x", "http://a.b"]);
        assert_eq!(parse_query("folder:a folder:b").folder, ["a", "b"]);
        assert!(valid_date("2026-02-28") && !valid_date("2026-2-28") && !valid_date("2026-00-10") && !valid_date("2026-01-32") && !valid_date("abcd-01-01"));
    }

    #[test]
    fn similar_terms_find_typos_and_substrings() {
        let vocabulary: Vec<String> = ["search", "research", "searching", "serve", "authentication", "authenticate", "login", "logging", "xyz"].iter().map(|s| s.to_string()).collect();
        let found = similar_terms("serach", &vocabulary, 5);
        assert_eq!(found.first().map(String::as_str), Some("search"));
        assert!(!found.contains(&"xyz".to_owned()) && !found.contains(&"login".to_owned()));
        assert_eq!(similar_terms("search", &vocabulary, 5)[..2], ["research", "searching"]);
        assert!(similar_terms("authentcation", &vocabulary, 3).contains(&"authentication".to_owned()));
        assert!(similar_terms("ab", &vocabulary, 5).is_empty());
        assert_eq!(similar_terms("search", &vocabulary, 1).len(), 1);
        assert_eq!(edit_distance(&['a', 'b'], &['b', 'a']), 1);
        assert!(trigrams("abc").contains(" ab") && trigrams("abc").contains("bc "));
    }
}
