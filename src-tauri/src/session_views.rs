use crate::index::{trim, truthy};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

const PROJECT_ROOT: &str = "~/.frugale/deck/Projects";
const NO_TOPIC: &str = "No topic";

fn rows(index: &Value) -> &[Value] {
    index["sessions"].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn entries(value: &Value) -> impl Iterator<Item = (&String, &Value)> {
    // JavaScript enumerates array-index keys before other property names.
    fn property_index(key: &str) -> Option<u32> {
        let at: u32 = key.parse().ok()?;
        (at != u32::MAX && !key.starts_with('+') && (key == "0" || !key.starts_with('0'))).then_some(at)
    }
    let fields = || value.as_object().into_iter().flatten();
    let mut numbers: Vec<_> = fields().filter_map(|(k, v)| Some((property_index(k)?, k, v))).collect();
    numbers.sort_unstable_by_key(|&(at, _, _)| at);
    numbers.into_iter().map(|(_, k, v)| (k, v)).chain(fields().filter(|(k, _)| property_index(k).is_none()))
}

fn name(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn lower_names(value: &Value) -> HashMap<String, &str> {
    entries(value).filter_map(|(key, value)| Some((key.to_lowercase(), value.as_str()?))).collect()
}

fn group_chats<'a>(sessions: impl IntoIterator<Item = &'a Value>, fallback_id: bool) -> Vec<Value> {
    let mut chains: Vec<(&Value, Vec<&Value>)> = Vec::new();
    let mut by_id = HashMap::new();
    for session in sessions {
        let id = if fallback_id && !truthy(&session["chatId"]) { &session["id"] } else { &session["chatId"] };
        let at = *by_id.entry(id).or_insert_with(|| {
            chains.push((id, Vec::new()));
            chains.len() - 1
        });
        chains[at].1.push(session);
    }
    chains
        .into_iter()
        .map(|(id, list)| {
            let mut chat = list[0].clone();
            let first =
                |field: &str| list.iter().map(|s| &s[field]).find(|v| !v.is_null()).cloned().unwrap_or_default();
            let mut seen = HashSet::new();
            let tags: Vec<_> = list
                .iter()
                .flat_map(|s| s["tags"].as_array().into_iter().flatten())
                .filter(|tag| seen.insert(*tag))
                .collect();
            let user_group = first("userGroup");
            if fallback_id {
                chat["chatId"] = id.clone();
            }
            chat["pinned"] = json!(list.iter().any(|s| truthy(&s["pinned"])));
            chat["space"] = first("space");
            chat["tags"] = json!(tags);
            chat["topic"] = if user_group.is_null() { first("topic") } else { user_group.clone() };
            chat["userGroup"] = user_group;
            chat["earlier"] = json!(&list[1..]);
            chat
        })
        .collect()
}

type Group<'a> = (&'a str, Vec<&'a Value>);

#[derive(Default, Serialize)]
struct Workspace<'a> {
    name: &'a str,
    groups: Vec<Group<'a>>,
    chats: Vec<&'a Value>,
    spaces: Vec<Workspace<'a>>,
}

struct WorkspaceTree<'a> {
    workspaces: Vec<Workspace<'a>>,
    groups: Vec<Group<'a>>,
}

fn workspace<'a>(name: &'a str, spaces: &mut Vec<Workspace<'a>>, by_name: &mut HashMap<String, usize>) -> usize {
    *by_name.entry(name.to_lowercase()).or_insert_with(|| {
        spaces.push(Workspace { name, ..Default::default() });
        spaces.len() - 1
    })
}

fn build_tree<'a>(
    chats: impl IntoIterator<Item = &'a Value>,
    key_of: impl Fn(&'a Value) -> &'a str,
    group_spaces: &'a Value,
    parents: &'a Value,
    names: impl IntoIterator<Item = &'a str>,
    space_of: impl Fn(&'a Value) -> Option<&'a str>,
) -> WorkspaceTree<'a> {
    let mut spaces = Vec::new();
    let mut by_name = HashMap::new();
    let mut groups = Vec::new();
    let mut by_group = HashMap::new();
    for chat in chats {
        if let Some(space) = space_of(chat) {
            let at = workspace(space, &mut spaces, &mut by_name);
            spaces[at].chats.push(chat);
            continue;
        }
        let key = key_of(chat);
        let (parent, at) = *by_group.entry(key).or_insert_with(|| {
            let parent = group_spaces[key]
                .as_str()
                .filter(|name| !name.is_empty())
                .map(|name| workspace(name, &mut spaces, &mut by_name));
            let list = parent.map_or(&mut groups, |at| &mut spaces[at].groups);
            list.push((key, Vec::new()));
            (parent, list.len() - 1)
        });
        parent.map_or(&mut groups, |parent| &mut spaces[parent].groups)[at].1.push(chat);
    }
    for name in names {
        workspace(name, &mut spaces, &mut by_name);
    }
    let parents: HashMap<_, _> = entries(parents)
        .filter_map(|(child, parent)| Some((child.to_lowercase(), parent.as_str().filter(|name| !name.is_empty())?)))
        .collect();
    let mut pending: Vec<_> = (0..spaces.len()).collect();
    let mut nested = HashSet::new();
    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    while let Some(child) = pending.pop() {
        let mut at = spaces[child].name.to_lowercase();
        let Some(parent) = parents.get(&at) else { continue };
        let mut seen = HashSet::new();
        let loops = loop {
            let Some(next) = parents.get(&at) else { break false };
            if !seen.insert(at) {
                break true;
            }
            at = next.to_lowercase();
        };
        if loops {
            continue;
        }
        let len = spaces.len();
        let parent = workspace(parent, &mut spaces, &mut by_name);
        if parent == len {
            pending.push(parent);
        }
        children.entry(parent).or_default().push(child);
        nested.insert(child);
    }
    fn take<'a>(at: usize, spaces: &mut [Workspace<'a>], children: &HashMap<usize, Vec<usize>>) -> Workspace<'a> {
        let mut space = std::mem::take(&mut spaces[at]);
        space.spaces = children.get(&at).into_iter().flatten().map(|&child| take(child, spaces, children)).collect();
        space
    }
    let workspaces =
        (0..spaces.len()).filter(|at| !nested.contains(at)).map(|at| take(at, &mut spaces, &children)).collect();
    WorkspaceTree { workspaces, groups }
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Workspace,
    Group,
    Chat,
}

impl Kind {
    fn key(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Group => "group",
            Self::Chat => "chat",
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectItem {
    id: String,
    kind: Kind,
    name: String,
    description: String,
    folder: Option<String>,
    position: Option<i64>,
    parent: Option<usize>,
    children: Vec<usize>,
    count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_folder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session: Option<Value>,
}

impl ProjectItem {
    fn new(kind: Kind, label: &str, id: String, meta: &Value) -> Self {
        Self {
            id,
            kind,
            name: label.to_owned(),
            description: name(&meta["description"]).to_owned(),
            folder: meta["folder"].as_str().map(str::to_owned),
            position: meta["position"].as_i64(),
            parent: None,
            children: Vec::new(),
            count: 0,
            path: None,
            chat_folder: None,
            session: None,
        }
    }
}

#[derive(Default, Serialize)]
struct Projects {
    items: Vec<ProjectItem>,
    roots: Vec<usize>,
    count: usize,
}

impl Projects {
    fn attach(&mut self, at: usize, parent: Option<usize>) {
        self.items[at].parent = parent;
        match parent {
            Some(parent) => self.items[parent].children.push(at),
            None => self.roots.push(at),
        }
    }

    fn empty_owners(&self) -> impl Iterator<Item = &ProjectItem> {
        self.roots.iter().map(|&at| &self.items[at]).filter(|item| item.kind != Kind::Chat && item.count == 0)
    }
}

fn owner_key(kind: Kind, name: &str) -> String {
    format!("{}:{}", kind.key(), trim(name).to_lowercase())
}

fn owner(
    model: &mut Projects,
    by_id: &mut HashMap<String, usize>,
    kind: Kind,
    label: &Value,
    meta: &Value,
) -> Option<usize> {
    let label = name(label);
    if trim(label).is_empty() {
        return None;
    }
    let id = owner_key(kind, label);
    Some(*by_id.entry(id.clone()).or_insert_with(|| {
        model.items.push(ProjectItem::new(kind, label, id, meta));
        model.items.len() - 1
    }))
}

pub(crate) fn clean_path(path: &str) -> String {
    let path = trim(path).replace('\\', "/");
    let base = path.trim_end_matches('/');
    let drive = base.len() == 2 && base.as_bytes()[0].is_ascii_alphabetic() && base.ends_with(':');
    let unc = base.strip_prefix("//").is_some_and(|tail| {
        tail.split_once('/').is_some_and(|(host, share)| !host.is_empty() && !share.is_empty() && !share.contains('/'))
    });
    if path.len() != base.len() && (base.is_empty() || base == "~" || drive || unc) {
        format!("{base}/")
    } else {
        base.to_owned()
    }
}

fn build_projects<'a>(index: &Value, sessions: impl IntoIterator<Item = &'a Value>, main_folder: &str) -> Projects {
    let mut model = Projects::default();
    let mut by_id = HashMap::new();
    let mut parents = HashMap::new();
    let mut places = HashMap::new();
    let meta = &index["projectMeta"];
    for (kind, hierarchy) in [(Kind::Workspace, "workspaceParents"), (Kind::Group, "groupParents")] {
        for (label, meta) in entries(&meta[kind.key()]) {
            owner(&mut model, &mut by_id, kind, &json!(label), meta);
        }
        for (label, parent) in entries(&index[hierarchy]) {
            if let Some(child) = owner(&mut model, &mut by_id, kind, &json!(label), &Value::Null) {
                parents.insert(child, owner(&mut model, &mut by_id, kind, parent, &Value::Null));
            }
        }
    }
    for (label, workspace) in entries(&index["workspaces"]) {
        if let Some(group) = owner(&mut model, &mut by_id, Kind::Group, &json!(label), &Value::Null) {
            places.insert(group, owner(&mut model, &mut by_id, Kind::Workspace, workspace, &Value::Null));
        }
    }

    let mut sessions: Vec<_> = sessions.into_iter().collect();
    sessions.sort_by(|a, b| name(&b["lastAt"]).cmp(name(&a["lastAt"])));
    let chats = group_chats(sessions, true);
    let placements: Vec<_> = chats
        .iter()
        .map(|session| {
            let workspace = owner(&mut model, &mut by_id, Kind::Workspace, &session["space"], &Value::Null);
            let group = if truthy(&session["noGroup"]) {
                &Value::Null
            } else if !session["userGroup"].is_null() {
                &session["userGroup"]
            } else if workspace.is_none() {
                &session["topic"]
            } else {
                &Value::Null
            };
            owner(&mut model, &mut by_id, Kind::Group, group, &Value::Null).or(workspace)
        })
        .collect();

    let parent_of = |at| parents.get(&at).copied().flatten();
    for at in 0..model.items.len() {
        // Legacy hierarchy data can contain a cycle. Keep those owners reachable.
        let mut seen = HashSet::from([at]);
        let mut parent = parent_of(at);
        while let Some(next) = parent {
            if !seen.insert(next) {
                break;
            }
            parent = parent_of(next);
        }
        let nested = parent.is_none().then(|| parent_of(at)).flatten();
        model.attach(at, nested.or_else(|| places.get(&at).copied().flatten()));
    }

    model.count = chats.len();
    for (session, parent) in chats.into_iter().zip(placements) {
        let chat_meta = &meta["chat"];
        let id = name(&session["id"]);
        let mut item = ProjectItem::new(
            Kind::Chat,
            name(&session["title"]),
            format!("chat:{}", name(&session["chatId"])),
            &chat_meta[id],
        );
        item.folder = None;
        item.position = std::iter::once(&session)
            .chain(session["earlier"].as_array().into_iter().flatten())
            .find_map(|part| chat_meta[name(&part["id"])]["position"].as_i64());
        item.count = 1;
        let mut at = parent;
        while let Some(index) = at {
            let owner = &mut model.items[index];
            owner.count += 1;
            if owner.kind == Kind::Workspace && owner.chat_folder.is_none() && truthy(&session["cwd"]) {
                owner.chat_folder = session["cwd"].as_str().map(str::to_owned);
            }
            at = owner.parent;
        }
        item.session = Some(session);
        let at = model.items.len();
        model.items.push(item);
        model.attach(at, parent);
    }

    let positions: Vec<_> = model.items.iter().map(|item| item.position.unwrap_or_default()).collect();
    model.roots.sort_by_key(|&at| positions[at]);
    let mut pending: Vec<_> = model.roots.iter().map(|&at| (at, main_folder.to_owned())).collect();
    while let Some((at, parent_path)) = pending.pop() {
        let item = &mut model.items[at];
        if item.kind == Kind::Chat {
            continue;
        }
        let path = if let Some(folder) = item.folder.as_deref().filter(|folder| !folder.is_empty()) {
            clean_path(folder)
        } else if item.kind == Kind::Workspace {
            item.chat_folder
                .as_deref()
                .map(clean_path)
                .unwrap_or_else(|| format!("{}/{}", main_folder.strip_suffix('/').unwrap_or(main_folder), item.name))
        } else if parent_path.is_empty() {
            main_folder.to_owned()
        } else {
            parent_path
        };
        item.children.sort_by_key(|&at| positions[at]);
        pending.extend(item.children.iter().map(|&child| (child, path.clone())));
        item.path = Some(path);
    }
    model
}

fn hash_fields(value: &Value, fields: &[&str], hash: &mut DefaultHasher) {
    for field in fields {
        // The order of metadata names determines the order of siblings with equal positions.
        if let Some(map) = value[*field].as_object() {
            map.keys().for_each(|key| key.hash(hash));
        }
        value[*field].hash(hash);
    }
}

fn signature(hash: DefaultHasher) -> String {
    format!("{:016x}", hash.finish())
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct ProjectOptions {
    main_folder: String,
    open_ids: HashSet<String>,
    starts: Vec<Value>,
    signature: String,
}

pub(crate) fn projects(index: &Value, options: ProjectOptions) -> Value {
    let ProjectOptions { main_folder, open_ids, starts, signature: known } = options;
    let by_id: HashMap<_, _> = starts.iter().map(|start| (name(&start["id"]), start)).collect();
    let mut sessions: Vec<_> = rows(index)
        .iter()
        .filter(|session| {
            session["deck"] == true && (session["archived"] != true || open_ids.contains(name(&session["id"])))
        })
        .map(std::borrow::Cow::Borrowed)
        .collect();
    if !starts.is_empty() {
        let mut indexed = HashSet::new();
        for session in &mut sessions {
            let id = name(&session["id"]);
            if let Some(&start) = by_id.get(id) {
                indexed.insert(name(&start["id"]));
                let session = session.to_mut();
                for field in ["userGroup", "space", "projectPending"] {
                    session[field] = start[field].clone();
                }
            }
        }
        sessions.extend(
            starts
                .iter()
                .filter(|s| !indexed.contains(name(&s["id"])) && open_ids.contains(name(&s["id"])))
                .map(std::borrow::Cow::Borrowed),
        );
    }
    let mut hash = DefaultHasher::new();
    main_folder.hash(&mut hash);
    hash_fields(index, &["workspaces", "workspaceParents", "groupParents", "sidebarIcons"], &mut hash);
    hash_fields(&index["projectMeta"], &["workspace", "group", "chat"], &mut hash);
    for session in &sessions {
        hash_fields(
            session,
            &[
                "id",
                "chatId",
                "title",
                "deckTitle",
                "cwd",
                "lastAt",
                "space",
                "topic",
                "userGroup",
                "noGroup",
                "projectPending",
                "status",
            ],
            &mut hash,
        );
    }
    let signature = signature(hash);
    let model = (signature != known).then(|| build_projects(index, sessions.iter().map(|s| s.as_ref()), &main_folder));
    json!({ "sessions": rows(index), "signature": signature, "model": model })
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct SidebarOptions {
    topics: bool,
    space_filter: String,
    group_order: Vec<Value>,
    signature: String,
    edits: Vec<(String, String, String)>,
    // The `rev` of the session list the page holds; read by sessions_get.
    pub(crate) base: Option<u64>,
}

#[derive(Serialize)]
struct Branch<'a> {
    kind: Kind,
    name: &'a str,
    count: usize,
    branches: Vec<Branch<'a>>,
    chats: Vec<&'a str>,
}

impl Branch<'_> {
    fn key(&self) -> String {
        if self.kind == Kind::Workspace {
            format!("workspace:{}", self.name)
        } else {
            self.name.to_owned()
        }
    }
}

fn workspace_branch<'a>(
    space: &'a Workspace<'a>,
    rank: &HashMap<&str, usize>,
    counts: &mut HashMap<String, usize>,
) -> Branch<'a> {
    let mut branches: Vec<_> = space
        .spaces
        .iter()
        .map(|child| workspace_branch(child, rank, counts))
        .chain(space.groups.iter().map(group_branch))
        .collect();
    sort_branches(&mut branches, rank);
    let count = space.chats.len() + branches.iter().map(|branch| branch.count).sum::<usize>();
    counts.insert(space.name.to_lowercase(), count);
    Branch {
        kind: Kind::Workspace,
        name: space.name,
        count,
        branches,
        chats: space.chats.iter().map(|s| name(&s["chatId"])).collect(),
    }
}

fn group_branch<'a>((key, chats): &Group<'a>) -> Branch<'a> {
    Branch {
        kind: Kind::Group,
        name: key,
        count: chats.len(),
        branches: Vec::new(),
        chats: chats.iter().map(|s| name(&s["chatId"])).collect(),
    }
}

fn sort_branches(branches: &mut [Branch<'_>], rank: &HashMap<&str, usize>) {
    branches.sort_by_cached_key(|branch| {
        let key = branch.key();
        (key == NO_TOPIC, rank.get(key.as_str()).copied())
    });
}

fn ordered_keys(tree: &WorkspaceTree<'_>, saved: Vec<Value>) -> Vec<Value> {
    fn collect(space: &Workspace<'_>, keys: &mut Vec<Value>) {
        keys.push(json!(format!("workspace:{}", space.name)));
        keys.extend(space.groups.iter().map(|(key, _)| json!(key)));
        for space in &space.spaces {
            collect(space, keys);
        }
    }
    let mut keys = Vec::new();
    for space in &tree.workspaces {
        collect(space, &mut keys);
    }
    keys.extend(tree.groups.iter().map(|(key, _)| json!(key)));
    let mut seen: HashSet<_> = saved.iter().cloned().collect();
    keys.retain(|key| seen.insert(key.clone()));
    keys.extend(saved);
    keys
}

fn project_branch<'a>(item: &'a ProjectItem, model: &'a Projects) -> Branch<'a> {
    let children = || item.children.iter().map(|&at| &model.items[at]);
    Branch {
        kind: item.kind,
        name: &item.name,
        count: item.count,
        branches: children().filter(|item| side_owner(item)).map(|item| project_branch(item, model)).collect(),
        chats: children().filter_map(|item| item.session.as_ref().map(|s| name(&s["chatId"]))).collect(),
    }
}

fn side_owner(item: &ProjectItem) -> bool {
    item.kind != Kind::Chat && (item.count != 0 || !item.name.contains(['/', '\\']))
}

#[derive(Serialize)]
struct SpaceChoice<'a> {
    name: &'a str,
    count: usize,
    spaces: Vec<SpaceChoice<'a>>,
}

fn sidebar_spaces<'a>(spaces: &'a [Workspace<'a>], counts: &HashMap<String, usize>) -> Vec<SpaceChoice<'a>> {
    spaces
        .iter()
        .map(|space| SpaceChoice {
            name: space.name,
            count: counts.get(&space.name.to_lowercase()).copied().unwrap_or(0),
            spaces: sidebar_spaces(&space.spaces, counts),
        })
        .collect()
}

fn workspace_entries<'a>(spaces: &'a [Workspace<'a>], items: &mut Vec<&'a Workspace<'a>>) {
    for space in spaces {
        items.push(space);
        workspace_entries(&space.spaces, items);
    }
}

// Sidebar ages refresh independently. A transcript update within a local day does not rebuild rows.
fn local_day(at: &str) -> Option<(u16, u16, u16)> {
    use windows::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx},
    };

    let date = at.get(..10)?;
    if !date.is_ascii() || &date[4..5] != "-" || &date[7..8] != "-" {
        return None;
    }
    let mut utc = SYSTEMTIME {
        wYear: date[..4].parse().ok()?,
        wMonth: date[5..7].parse().ok()?,
        wDay: date[8..].parse().ok()?,
        ..Default::default()
    };
    if at.len() > 10 {
        let (time, zone) = at.get(10..)?.strip_prefix('T')?.split_at_checked(8)?;
        if !time.is_ascii() || &time[2..3] != ":" || &time[5..6] != ":" {
            return None;
        }
        utc.wHour = time[..2].parse().ok()?;
        utc.wMinute = time[3..5].parse().ok()?;
        utc.wSecond = time[6..].parse().ok()?;
        let zone =
            zone.strip_prefix('.').map_or(zone, |fraction| fraction.trim_start_matches(|c: char| c.is_ascii_digit()));
        if zone.is_empty() {
            return Some((utc.wYear, utc.wMonth, utc.wDay));
        }
        if zone != "Z" {
            let (sign, offset) = zone.split_at_checked(1)?;
            let direction = match sign {
                "+" => 1,
                "-" => -1,
                _ => return None,
            };
            let (hours, minutes) = offset.split_at_checked(2)?;
            let hours: i64 = hours.parse().ok()?;
            let minutes: i64 = minutes.strip_prefix(':').unwrap_or(minutes).parse().ok()?;
            if !(0..24).contains(&hours) || !(0..60).contains(&minutes) {
                return None;
            }
            let mut file = FILETIME::default();
            unsafe { SystemTimeToFileTime(&utc, &mut file) }.ok()?;
            let ticks = (u64::from(file.dwHighDateTime) << 32) | u64::from(file.dwLowDateTime);
            let ticks = ticks.checked_add_signed(-direction * (hours * 60 + minutes) * 600_000_000)?;
            file.dwLowDateTime = ticks as u32;
            file.dwHighDateTime = (ticks >> 32) as u32;
            unsafe { FileTimeToSystemTime(&file, &mut utc) }.ok()?;
        }
    }
    let mut local = SYSTEMTIME::default();
    unsafe { SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local) }.ok()?;
    Some((local.wYear, local.wMonth, local.wDay))
}

fn sidebar_space<'a>(
    chat: &'a Value,
    topics: bool,
    group_spaces: &HashMap<String, &'a str>,
    group_up: &HashMap<String, &str>,
) -> Option<&'a str> {
    if let Some(space) = chat["space"].as_str() {
        return Some(space);
    }
    if topics || truthy(&chat["noGroup"]) {
        return None;
    }
    let mut at = chat["userGroup"].as_str().or_else(|| chat["topic"].as_str())?.to_lowercase();
    let mut seen = HashSet::new();
    while !at.is_empty() {
        if let Some(&space) = group_spaces.get(&at).filter(|space| !space.is_empty()) {
            return Some(space);
        }
        let next = group_up.get(&at)?.to_lowercase();
        if !seen.insert(at) {
            break;
        }
        at = next;
    }
    None
}

pub(crate) fn sidebar(index: &mut Value, options: SidebarOptions) -> Value {
    let SidebarOptions { topics, space_filter, group_order, signature: known, edits, .. } = options;
    for (kind, key, value) in edits {
        if kind == "sessions" {
            for session in index["sessions"].as_array_mut().into_iter().flatten().filter(|s| s["chatId"] == key) {
                session["space"] = if value.is_empty() { Value::Null } else { json!(value) };
            }
        } else if matches!(kind.as_str(), "workspaces" | "workspaceParents") {
            if value.is_empty() {
                if let Some(map) = index[&kind].as_object_mut() {
                    map.remove(&key);
                }
            } else {
                index[&kind][key] = json!(value);
            }
        }
    }
    let mut hash = DefaultHasher::new();
    topics.hash(&mut hash);
    hash_fields(index, &["workspaces", "workspaceParents", "groupParents", "sidebarIcons"], &mut hash);
    hash_fields(&index["projectMeta"], &["workspace", "group", "chat"], &mut hash);
    index["ambiguous"].as_array().map(Vec::len).hash(&mut hash);
    let mut days = HashMap::new();
    for session in rows(index) {
        hash_fields(
            session,
            &["id", "chatId", "title", "cwd", "pinned", "deck", "space", "tags", "topic", "userGroup", "noGroup"],
            &mut hash,
        );
        let at = name(&session["lastAt"]);
        match *days.entry(at).or_insert_with(|| local_day(at)) {
            Some(day) => day.hash(&mut hash),
            None => at.hash(&mut hash),
        }
    }
    let sign = |filter: &str, rank: &[Value]| {
        let mut hash = hash.clone();
        filter.hash(&mut hash);
        rank.hash(&mut hash);
        signature(hash)
    };
    if sign(&space_filter, &group_order) == known {
        return Value::Null;
    }

    let sessions: Vec<_> = rows(index).iter().filter(|s| s["deck"] == true).collect();
    let chats = group_chats(sessions.iter().copied(), false);
    let unpinned: Vec<_> = chats.iter().filter(|s| s["pinned"] != true).collect();
    let group_spaces = lower_names(&index["workspaces"]);
    let group_up = lower_names(&index["groupParents"]);
    fn folder_key(chat: &Value) -> &str {
        name(&chat["cwd"])
    }
    fn topic_key(chat: &Value) -> &str {
        chat["topic"].as_str().unwrap_or(NO_TOPIC)
    }
    let key_of = if topics { topic_key } else { folder_key };
    let space_of = |chat| sidebar_space(chat, topics, &group_spaces, &group_up);
    let tree =
        build_tree(unpinned.iter().copied(), key_of, &index["workspaces"], &index["workspaceParents"], [], space_of);
    let mut tree_spaces = Vec::new();
    workspace_entries(&tree.workspaces, &mut tree_spaces);
    let parents = &index["workspaceParents"];
    let mut seen = HashSet::new();
    let names: Vec<_> = tree_spaces
        .iter()
        .map(|s| s.name)
        .chain(entries(&index["projectMeta"]["workspace"]).map(|(name, _)| name.as_str()))
        .chain(chats.iter().filter_map(|s| s["space"].as_str()))
        .chain(entries(&index["workspaces"]).filter_map(|(_, space)| space.as_str()))
        .chain(entries(parents).filter_map(|(_, parent)| parent.as_str()))
        .chain(entries(parents).map(|(child, _)| child.as_str()))
        .filter(|name| !name.is_empty() && seen.insert(*name))
        .collect();
    let picker = build_tree([], key_of, &Value::Null, parents, names.iter().copied(), |_| None);
    let mut choices = Vec::new();
    workspace_entries(&picker.workspaces, &mut choices);
    let selected = choices.into_iter().find(|space| space.name.to_lowercase() == space_filter);
    let mut selected_spaces = Vec::new();
    if let Some(space) = selected {
        selected_spaces.push(space);
        workspace_entries(&space.spaces, &mut selected_spaces);
    }
    let selected_names: HashSet<_> = selected_spaces.iter().map(|space| space.name.to_lowercase()).collect();
    let filter = if selected.is_some() { space_filter.as_str() } else { "" };
    let pinned: Vec<_> = chats
        .iter()
        .filter(|chat| {
            chat["pinned"] == true
                && (selected.is_none()
                    || space_of(chat)
                        .or_else(|| index["workspaces"][key_of(chat)].as_str())
                        .is_some_and(|space| selected_names.contains(&space.to_lowercase())))
        })
        .map(|chat| name(&chat["chatId"]))
        .collect();

    let order = ordered_keys(&tree, group_order);
    let rank: HashMap<_, _> = order.iter().enumerate().filter_map(|(at, key)| Some((key.as_str()?, at))).collect();
    let mut workspaces = Vec::new();
    let mut groups = Vec::new();
    let mut loose = Vec::new();
    let mut empty_workspaces = Vec::new();
    let mut empty_groups = Vec::new();
    let counts;
    let project_model;
    if topics {
        let ids: HashSet<_> = unpinned.iter().map(|chat| &chat["chatId"]).collect();
        project_model =
            build_projects(index, sessions.iter().copied().filter(|s| ids.contains(&s["chatId"])), PROJECT_ROOT);
        counts = project_model
            .items
            .iter()
            .filter(|item| item.kind == Kind::Workspace)
            .map(|item| (item.name.to_lowercase(), item.count))
            .collect();
        if let Some(space) = selected {
            let id = owner_key(Kind::Workspace, space.name);
            if let Some(item) = project_model.items.iter().find(|item| item.id == id) {
                workspaces.push(project_branch(item, &project_model));
            }
        } else {
            for &at in &project_model.roots {
                let item = &project_model.items[at];
                if let Some(session) = item.session.as_ref() {
                    loose.push(name(&session["chatId"]));
                } else if side_owner(item) {
                    let branch = project_branch(item, &project_model);
                    if item.kind == Kind::Workspace {
                        workspaces.push(branch);
                    } else {
                        groups.push(branch);
                    }
                }
            }
        }
    } else {
        fn select<'a>(branches: Vec<Branch<'a>>, filter: &str) -> Option<Branch<'a>> {
            for branch in branches {
                if branch.kind != Kind::Workspace {
                    continue;
                }
                if branch.name.to_lowercase() == filter {
                    return Some(branch);
                }
                if let Some(found) = select(branch.branches, filter) {
                    return Some(found);
                }
            }
            None
        }
        let mut folder_counts = HashMap::new();
        workspaces = tree.workspaces.iter().map(|space| workspace_branch(space, &rank, &mut folder_counts)).collect();
        counts = folder_counts;
        if selected.is_some() {
            workspaces = select(workspaces, filter).into_iter().collect();
        } else {
            groups = tree.groups.iter().map(group_branch).collect();
            sort_branches(&mut workspaces, &rank);
            sort_branches(&mut groups, &rank);
            project_model = build_projects(index, sessions.iter().copied(), PROJECT_ROOT);
            for item in project_model.empty_owners() {
                let branch = project_branch(item, &project_model);
                if item.kind == Kind::Workspace {
                    empty_workspaces.push(branch);
                } else {
                    empty_groups.push(branch);
                }
            }
        }
    }
    let mut seen = HashSet::new();
    let group_names: Vec<_> = rows(index)
        .iter()
        .filter_map(|s| s["topic"].as_str())
        .chain(entries(&index["projectMeta"]["group"]).map(|(name, _)| name.as_str()))
        .filter(|name| !name.is_empty() && seen.insert(*name))
        .collect();
    let picker = sidebar_spaces(&picker.workspaces, &counts);
    let mut picker_hash = DefaultHasher::new();
    let picker = json!(picker);
    picker.hash(&mut picker_hash);
    chats.len().hash(&mut picker_hash);
    json!({
        "signature": sign(filter, &order), "order": order, "filter": filter, "topics": topics,
        "chats": chats, "pinned": pinned, "workspaces": workspaces, "groups": groups, "loose": loose,
        "emptyWorkspaces": empty_workspaces, "emptyGroups": empty_groups,
        "picker": picker, "pickerSignature": signature(picker_hash), "spaceNames": names, "groupNames": group_names,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_chats_in_input_order_and_merges_metadata() {
        let index = json!({"sessions": [
            {"id":"s1","chatId":"c1","title":"First","lastAt":"2026-01-03","pinned":false,"space":"Work","tags":["a"],"topic":"T","parentId":null},
            {"id":"s2","chatId":"c1","title":"Second","lastAt":"2026-01-02","pinned":true,"space":null,"tags":["b","a"],"topic":null,"parentId":"s1"},
            {"id":"s3","chatId":"c2","title":"Third","lastAt":"2026-01-01","pinned":false,"space":null,"tags":[],"topic":"U","parentId":null}
        ]});
        let chats = group_chats(rows(&index), false);
        assert_eq!(chats.len(), 2);
        assert_eq!(chats[0]["id"], "s1");
        assert_eq!(chats[0]["earlier"], json!([index["sessions"][1]]));
        assert_eq!(chats[1]["earlier"], json!([]));
        assert_eq!(chats[0]["pinned"], true);
        assert_eq!(chats[0]["space"], "Work");
        assert_eq!(chats[0]["tags"], json!(["a", "b"]));
        assert_eq!(chats[0]["topic"], "T");
        assert_eq!(chats[1]["space"], Value::Null);
        assert_eq!(chats[1]["topic"], "U");

        let head_wins = json!({"sessions": [
            {"id":"a","chatId":"x","lastAt":"2026","pinned":false,"space":"OlderSpace","tags":[],"topic":"OlderTopic","parentId":null},
            {"id":"b","chatId":"x","lastAt":"2025","pinned":false,"space":"HeadSpace","tags":[],"topic":"HeadTopic","parentId":null}
        ]});
        assert_eq!(group_chats(rows(&head_wins), false)[0]["space"], "OlderSpace");

        let hand_grouped = json!({"sessions": [
            {"id":"h1","chatId":"y","lastAt":"2026","pinned":false,"space":null,"tags":[],"topic":"Auto","userGroup":null,"parentId":null},
            {"id":"h2","chatId":"y","lastAt":"2025","pinned":false,"space":null,"tags":[],"topic":null,"userGroup":"Hand","parentId":null}
        ]});
        let chats = group_chats(rows(&hand_grouped), false);
        assert_eq!(chats[0]["userGroup"], "Hand");
        assert_eq!(chats[0]["topic"], "Hand");
    }

    #[test]
    fn builds_folder_tree_with_workspace_nesting() {
        let index = json!({"sessions": [{"id":"a","space":"Client A"}, {"id":"b"}, {"id":"c"}, {"id":"d"}]});
        let chats = rows(&index);
        fn id(chat: &Value) -> &str {
            name(&chat["id"])
        }
        fn key(chat: &Value) -> &str {
            if id(chat) == "d" {
                "b"
            } else {
                id(chat)
            }
        }
        fn space(chat: &Value) -> Option<&str> {
            chat["space"].as_str()
        }

        let assignments = json!({"b":"Work"});
        let tree = build_tree(chats, key, &assignments, &Value::Null, [], space);
        assert_eq!(
            json!(tree.workspaces),
            json!([
                {"name":"Client A","groups":[],"chats":[chats[0]],"spaces":[]},
                {"name":"Work","groups":[["b",[chats[1],chats[3]]]],"chats":[],"spaces":[]}
            ])
        );
        assert_eq!(json!(tree.groups), json!([["c", [chats[2]]]]));

        let plain = build_tree(chats, id, &Value::Null, &Value::Null, [], space);
        assert_eq!(json!(plain.workspaces), json!([{"name":"Client A","groups":[],"chats":[chats[0]],"spaces":[]}]));
        assert_eq!(json!(plain.groups), json!([["b", [chats[1]]], ["c", [chats[2]]], ["d", [chats[3]]]]));

        let parents = json!({"work":"Clients","client a":"clients"});
        let nested = build_tree(chats, key, &assignments, &parents, [], space);
        assert_eq!(
            nested
                .workspaces
                .iter()
                .map(|w| (w.name, w.spaces.iter().map(|c| c.name).collect::<Vec<_>>()))
                .collect::<Vec<_>>(),
            [("Clients", vec!["Work", "Client A"])]
        );
        let parents = json!({"Client A":"X","X":"Client A"});
        let looped = build_tree(chats, id, &Value::Null, &parents, [], space);
        assert_eq!(looped.workspaces.iter().map(|w| (w.name, w.spaces.len())).collect::<Vec<_>>(), [("Client A", 0)]);

        let placed = build_tree(chats, id, &assignments, &Value::Null, [], |chat| {
            space(chat).or((id(chat) == "c").then_some("Work"))
        });
        assert_eq!(placed.workspaces.iter().find(|w| w.name == "Work").unwrap().chats, [&chats[2]]);
        assert_eq!(json!(placed.groups), json!([["d", [chats[3]]]]));
    }

    fn item<'a>(model: &'a Projects, id: &str) -> &'a ProjectItem {
        model.items.iter().find(|item| item.id == id).unwrap()
    }

    #[test]
    fn projects_place_chains_owners_and_folders() {
        let index = json!({
            "projectMeta":{"workspace":{"Empty":{"position":1}},"group":{"Empty":{"position":1}},
                "chat":{"recent":{"description":"Latest"},"old":{"position":2},"loose":{"position":1}}},
            "workspaceParents":{"Inner":"Outer"},"groupParents":{"Child":"Parent"},"workspaces":{"Parent":"Inner"},
            "sessions":[
                {"id":"recent","chatId":"chain","userGroup":"CHILD","lastAt":"2026-12-16","cwd":"F:\\Chat","tags":[]},
                {"id":"old","chatId":"chain","lastAt":"2026-12-15","cwd":"F:\\Old","tags":[]},
                {"id":"direct","chatId":"direct","space":"Outer","topic":"AutoTopic","lastAt":"2026-12-14","cwd":"F:\\Direct","tags":[]},
                {"id":"loose","chatId":"loose","noGroup":true,"lastAt":"2026-12-13","cwd":"F:\\Loose","tags":[]}
            ]
        });
        let model = build_projects(&index, rows(&index), PROJECT_ROOT);
        assert_eq!(model.count, 3);
        assert_eq!(item(&model, "group:parent").count, 1);
        assert_eq!(item(&model, "workspace:outer").path.as_deref(), Some("F:/Chat"));
        assert_eq!(item(&model, "group:child").path.as_deref(), Some("F:/Chat"));
        let chain = item(&model, "chat:chain");
        assert_eq!(chain.session.as_ref().unwrap()["earlier"][0]["id"], "old");
        assert_eq!(chain.description, "Latest");
        assert_eq!(model.items[item(&model, "chat:direct").parent.unwrap()].id, "workspace:outer");
        assert_eq!(item(&model, "chat:loose").parent, None);
        assert_eq!(item(&model, "workspace:empty").path, Some(format!("{PROJECT_ROOT}/Empty")));
        assert_eq!(chain.position, Some(2));
        assert_eq!(item(&model, "chat:loose").position, Some(1));
    }

    #[test]
    fn projects_keep_empty_owners_in_position_order() {
        let index = json!({
            "projectMeta":{"workspace":{"Blank":{"position":1},"Busy":{"position":2}},"group":{"Solo":{"folder":"F:/own","position":1}}},
            "sessions":[{"id":"one","chatId":"one","space":"Busy","lastAt":"2026-12-16","cwd":"F:/Chat"}]
        });
        let model = build_projects(&index, rows(&index), PROJECT_ROOT);
        assert_eq!(
            model.empty_owners().map(|item| item.id.as_str()).collect::<Vec<_>>(),
            ["workspace:blank", "group:solo"]
        );
        assert_eq!(item(&model, "group:solo").path.as_deref(), Some("F:/own"));
    }

    #[test]
    fn sidebar_ranks_mixed_siblings_and_filters_pinned_chats() {
        let mut index = json!({
            "workspaceParents":{"Sub":"Work"},
            "workspaces":{"F:/group":"Work","F:/outer":"Work"},
            "groupParents":{"Child":"F:/outer"},
            "sessions":[
                {"id":"p","chatId":"pin","deck":true,"pinned":true,"userGroup":"Child","cwd":"F:/pin","lastAt":"2026-12-16T12:00:00Z"},
                {"id":"a","chatId":"a","deck":true,"cwd":"F:/group"},
                {"id":"b","chatId":"b","deck":true,"space":"Sub","cwd":"F:/sub"},
                {"id":"e","chatId":"e","deck":false,"cwd":"F:/external"}
            ]
        });
        let rank = vec![json!("F:/group"), json!("workspace:Sub")];
        let view = sidebar(
            &mut index,
            SidebarOptions { group_order: rank, space_filter: "work".into(), ..Default::default() },
        );
        assert_eq!(view["chats"].as_array().unwrap().len(), 3);
        assert_eq!(view["pinned"], json!(["pin"]));
        assert_eq!(view["workspaces"][0]["branches"][0]["name"], "F:/group");
        assert_eq!(view["workspaces"][0]["branches"][1]["name"], "Sub");
        assert_eq!(view["workspaces"][0]["count"], 2);
        index["sessions"][0]["lastAt"] = json!("2026-12-16T12:00:20Z");
        let same = sidebar(
            &mut index,
            SidebarOptions {
                group_order: view["order"].as_array().unwrap().clone(),
                space_filter: "work".into(),
                signature: name(&view["signature"]).into(),
                ..Default::default()
            },
        );
        assert_eq!(same, Value::Null);
        let other = sidebar(&mut index, SidebarOptions { space_filter: "sub".into(), ..Default::default() });
        assert_eq!(other["pinned"], json!([]));
        assert_eq!(other["workspaces"][0]["name"], "Sub");

        let topics = sidebar(&mut index, SidebarOptions { topics: true, ..Default::default() });
        assert_eq!(topics["pinned"], json!(["pin"]));
        assert_eq!(topics["loose"], json!(["a"]));
        assert_eq!(topics["workspaces"][0]["name"], "Work");
        assert_eq!(topics["workspaces"][0]["branches"][0]["name"], "Sub");
        assert_eq!(topics["workspaces"][0]["count"], 1);
        assert_eq!(topics["groups"], json!([]));

        let mut branches = [group_branch(&(NO_TOPIC, Vec::new())), group_branch(&("Ranked", Vec::new()))];
        sort_branches(&mut branches, &HashMap::from([(NO_TOPIC, 0), ("Ranked", 1)]));
        assert_eq!(branches.map(|branch| branch.name), ["Ranked", NO_TOPIC]);
    }

    #[test]
    fn sidebar_dates_and_project_path_roots() {
        assert_eq!(local_day("2026-12-16T12:30:00.125+05:30"), local_day("2026-12-16T07:00:00Z"));
        assert_eq!(local_day("2026-12-15T22:00:00-0500"), local_day("2026-12-16T03:00:00Z"));
        assert_eq!(clean_path(r"  F:\Work\\ "), "F:/Work");
        assert_eq!(clean_path(r"F:\"), "F:/");
        assert_eq!(clean_path("~/"), "~/");
        assert_eq!(clean_path(r"\\server\share\"), "//server/share/");
    }

    #[test]
    fn projects_filter_archives_and_include_pending_and_unsorted_sessions() {
        let index = json!({"sessions":[
            {"id":"old","chatId":"chain","deck":true,"lastAt":"2026-12-15","title":"Old"},
            {"id":"recent","chatId":"chain","deck":true,"archived":true,"lastAt":"2026-12-16","title":"Recent"},
            {"id":"closed","deck":true,"archived":true},
            {"id":"external","deck":false}
        ]});
        let opts = || ProjectOptions {
            open_ids: HashSet::from(["recent".into(), "start".into()]),
            starts: vec![
                json!({"id":"recent","chatId":"recent","title":"New chat","userGroup":"Group","space":null,"projectPending":true}),
                json!({"id":"start","chatId":"start","title":"Starting","userGroup":null,"space":null,"projectPending":true}),
            ],
            main_folder: PROJECT_ROOT.into(),
            ..Default::default()
        };
        let view = projects(&index, opts());
        assert_eq!(view["sessions"].as_array().unwrap().len(), 4);
        assert_eq!(view["model"]["count"], 2);
        let items = view["model"]["items"].as_array().unwrap();
        let chain = items.iter().find(|item| item["id"] == "chat:chain").unwrap();
        assert_eq!(chain["name"], "Recent", "an indexed chat shows its own title");
        assert_eq!(chain["session"]["earlier"][0]["id"], "old");
        let start = items.iter().find(|item| item["id"] == "chat:start").unwrap();
        assert_eq!(start["session"]["projectPending"], true);
        assert_eq!(
            projects(&index, ProjectOptions { signature: name(&view["signature"]).into(), ..opts() })["model"],
            Value::Null
        );
    }
}
