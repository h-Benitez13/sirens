mod agents;
mod canvas;
mod term;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const MAX_NODES: usize = 12;

#[derive(Debug, Serialize, Deserialize, Default)]
struct Node {
    id: String,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Edge {
    from: String,
    to: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    style: Style,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<u32>,
}

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Style {
    #[default]
    Call,
    Return,
}

impl std::fmt::Display for Style {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Style::Call => write!(f, "call"),
            Style::Return => write!(f, "return"),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Drawing {
    title: String,
    #[serde(default)]
    nodes: Vec<Node>,
    #[serde(default)]
    edges: Vec<Edge>,
}

// --- Core operations (validate first, write only if the whole edit succeeds) ---

fn load(path: &Path) -> Result<Drawing> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read drawing file {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("invalid drawing file {}", path.display()))
}

fn save(path: &Path, drawing: &Drawing) -> Result<()> {
    let json = serde_json::to_string_pretty(drawing)?;
    let tmp = path.with_extension("sirens.tmp");
    std::fs::write(&tmp, &json).with_context(|| format!("cannot write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

fn create(path: &Path, title: &str) -> Result<()> {
    if path.exists() {
        bail!(
            "{} already exists; refusing to overwrite an existing drawing",
            path.display()
        );
    }
    let drawing = Drawing {
        title: title.to_string(),
        nodes: Vec::new(),
        edges: Vec::new(),
    };
    save(path, &drawing)
}

fn add_node(path: &Path, node: Node) -> Result<()> {
    let mut drawing = load(path)?;
    if drawing.nodes.len() >= MAX_NODES {
        bail!(
            "cannot add node '{}': a drawing holds at most {} nodes",
            node.id,
            MAX_NODES
        );
    }
    if drawing.nodes.iter().any(|n| n.id == node.id) {
        bail!("node id '{}' already exists", node.id);
    }
    drawing.nodes.push(node);
    save(path, &drawing)
}

fn add_edge(path: &Path, edge: Edge) -> Result<()> {
    let mut drawing = load(path)?;
    if !drawing.nodes.iter().any(|n| n.id == edge.from) {
        bail!("edge references unknown node '{}'", edge.from);
    }
    if !drawing.nodes.iter().any(|n| n.id == edge.to) {
        bail!("edge references unknown node '{}'", edge.to);
    }
    drawing.edges.push(edge);
    save(path, &drawing)
}

fn render(drawing: &Drawing) -> String {
    let mut out = String::new();
    out.push_str(&drawing.title);
    out.push_str("\n\n");

    if !drawing.nodes.is_empty() {
        out.push_str("Nodes:\n");
        for node in &drawing.nodes {
            out.push_str(&format!("  {} — {}", node.id, node.label));
            if let Some(loc) = location(node.file.as_deref(), node.line) {
                out.push_str(&format!(" ({})", loc));
            }
            out.push('\n');
        }
    }

    if !drawing.edges.is_empty() {
        out.push_str("\nEdges:\n");
        for edge in &drawing.edges {
            let arrow = match edge.style {
                Style::Call => format!("--{}-->", edge.label),
                Style::Return => format!("<..{}..>", edge.label),
            };
            out.push_str(&format!("  {} {} {}", edge.from, arrow, edge.to));
            if let Some(loc) = location(edge.file.as_deref(), edge.line) {
                out.push_str(&format!(" ({})", loc));
            }
            out.push('\n');
        }
    }

    out
}

fn has_anchor(drawing: &Drawing) -> bool {
    drawing
        .nodes
        .iter()
        .any(|node| node.file.is_some() || node.line.is_some())
        || drawing
            .edges
            .iter()
            .any(|edge| edge.file.is_some() || edge.line.is_some())
}

/// Why `render` printed a text list. The program does not search for a repo
/// and does not attempt the canvas. Say that, or the text frame looks like a
/// silent fallback.
fn explain_render(drawing: &Drawing) -> String {
    let mut note = String::from(
        "note: this is the text frame. the canvas is `sirens watch <file>`.\n",
    );
    if !has_anchor(drawing) {
        note.push_str(
            "  this drawing has no file:line, so it is not tied to a checkout.\n  \
             that does not block the canvas.\n",
        );
    }
    note
}

fn location(file: Option<&str>, line: Option<u32>) -> Option<String> {
    match (file, line) {
        (Some(f), Some(l)) => Some(format!("{}:{}", f, l)),
        (Some(f), None) => Some(f.to_string()),
        (None, Some(l)) => Some(l.to_string()),
        (None, None) => None,
    }
}

// --- CLI ---

#[derive(Parser)]
#[command(
    name = "sirens",
    about = "A terminal canvas any coding agent can draw on",
    version
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a new drawing file
    New {
        /// Path of the drawing file to create
        path: PathBuf,
        /// Title of the drawing
        #[arg(short, long)]
        title: String,
    },
    /// Add a node to a drawing
    AddNode {
        /// Path of the drawing file
        path: PathBuf,
        /// Unique node id
        #[arg(short, long)]
        id: String,
        /// Human-readable node label
        #[arg(short, long)]
        label: String,
        /// Source file the node points at
        #[arg(long)]
        file: Option<String>,
        /// Source line the node points at
        #[arg(long)]
        line: Option<u32>,
    },
    /// Add an edge between two existing nodes
    AddEdge {
        /// Path of the drawing file
        path: PathBuf,
        /// Id of the node the edge starts from
        #[arg(short = 'f', long = "from")]
        from: String,
        /// Id of the node the edge goes to
        #[arg(short = 't', long = "to")]
        to: String,
        /// Edge label
        #[arg(short, long)]
        label: String,
        /// Edge style
        #[arg(short, long, default_value = "call")]
        style: StyleArg,
        /// Source file the edge points at
        #[arg(long)]
        file: Option<String>,
        /// Source line the edge points at
        #[arg(long)]
        line: Option<u32>,
    },
    /// Print one plain-text frame of the drawing
    Render {
        /// Path of the drawing file
        path: PathBuf,
    },
    /// Open the drawing as a rataflow canvas in this terminal
    Watch {
        /// Path of the drawing file
        path: PathBuf,
    },
    /// Open the tuios agent map (read-only)
    Agents {
        /// Read the agent list from a `list-agents --json` file instead of asking tuios
        #[arg(long)]
        file: Option<PathBuf>,
        /// Print one plain-text frame and exit
        #[arg(long)]
        once: bool,
        /// Show where each click lands in the hint bar
        #[arg(long)]
        debug_clicks: bool,
        /// With `--once`: also draw the interaction feed from a `read-agent-messages --json` file,
        /// as it would look just after the newest message
        #[arg(long, requires = "once")]
        mail_file: Option<PathBuf>,
        /// Width in columns for `--once`
        #[arg(long, default_value_t = 118)]
        width: u16,
    },
    /// Run as an MCP server (not in this slice)
    Mcp,
    /// Register sirens with agent configs (not in this slice)
    Install,
}

#[derive(Debug, Clone, clap::ValueEnum)]
#[value(rename_all = "lowercase")]
enum StyleArg {
    Call,
    Return,
}

impl From<StyleArg> for Style {
    fn from(value: StyleArg) -> Self {
        match value {
            StyleArg::Call => Style::Call,
            StyleArg::Return => Style::Return,
        }
    }
}

fn main() {
    let cli = Cli::parse();
    let code = match run(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err:#}");
            1
        }
    };
    std::process::exit(code);
}

fn run(cli: Cli) -> Result<i32> {
    match cli.command {
        Command::New { path, title } => {
            create(&path, &title)?;
            println!("created {}", path.display());
            Ok(0)
        }
        Command::AddNode {
            path,
            id,
            label,
            file,
            line,
        } => {
            add_node(
                &path,
                Node {
                    id,
                    label,
                    file,
                    line,
                },
            )?;
            Ok(0)
        }
        Command::AddEdge {
            path,
            from,
            to,
            label,
            style,
            file,
            line,
        } => {
            add_edge(
                &path,
                Edge {
                    from,
                    to,
                    label,
                    style: style.into(),
                    file,
                    line,
                },
            )?;
            Ok(0)
        }
        Command::Agents { file, once, debug_clicks, mail_file, width } => {
            let source = agents::Source::new(file);
            if once {
                agents::once(&source, width, mail_file.as_deref())?;
            } else {
                agents::live(&source, debug_clicks)?;
            }
            Ok(0)
        }
        Command::Render { path } => {
            let drawing = load(&path)?;
            eprint!("{}", explain_render(&drawing));
            print!("{}", render(&drawing));
            Ok(0)
        }
        Command::Watch { path } => {
            let drawing = load(&path)?;
            canvas::open(&drawing)?;
            Ok(0)
        }
        // TODO: MCP server for agent tool registration
        Command::Mcp => {
            eprintln!("mcp is not implemented yet");
            Ok(2)
        }
        // TODO: register sirens into agent configs (Claude, Pi, etc.)
        Command::Install => {
            eprintln!("install is not implemented yet");
            Ok(2)
        }
    }
}

// --- Tests ---

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "sirens-test-{}-{}",
                name,
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self, file: &str) -> PathBuf {
            self.0.join(file)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn node(id: &str, label: &str) -> Node {
        Node {
            id: id.to_string(),
            label: label.to_string(),
            file: None,
            line: None,
        }
    }

    #[test]
    fn new_add_render_matches_fixture() {
        let dir = TempDir::new("fixture");
        let path = dir.path("order.json");

        create(&path, "Order status").unwrap();
        add_node(
            &path,
            Node {
                id: "api".to_string(),
                label: "API".to_string(),
                file: Some("order.ts".to_string()),
                line: Some(12),
            },
        )
        .unwrap();
        add_node(&path, node("store", "Store")).unwrap();
        add_edge(
            &path,
            Edge {
                from: "api".to_string(),
                to: "store".to_string(),
                label: "set status".to_string(),
                style: Style::Call,
                file: Some("order.ts".to_string()),
                line: Some(12),
            },
        )
        .unwrap();
        add_edge(
            &path,
            Edge {
                from: "store".to_string(),
                to: "api".to_string(),
                label: "order".to_string(),
                style: Style::Return,
                file: None,
                line: None,
            },
        )
        .unwrap();

        let drawing = load(&path).unwrap();
        let fixture = include_str!("../tests/fixture.txt");
        assert_eq!(render(&drawing), fixture);
        let note = explain_render(&drawing);
        assert!(note.contains("the canvas is `sirens watch <file>`"));
        assert!(!note.contains("not tied to a checkout"));
    }

    #[test]
    fn render_explains_when_the_drawing_has_no_repo_anchor() {
        let drawing = Drawing {
            title: "Login flow".to_string(),
            nodes: vec![node("form", "Login form")],
            edges: vec![],
        };
        let note = explain_render(&drawing);
        assert!(note.contains("sirens watch"));
        assert!(note.contains("not tied to a checkout"));
        assert!(note.contains("does not block the canvas"));
    }

    #[test]
    fn edge_to_unknown_node_fails_and_leaves_file_unchanged() {
        let dir = TempDir::new("unknown");
        let path = dir.path("d.json");
        create(&path, "T").unwrap();
        add_node(&path, node("a", "A")).unwrap();

        let before = std::fs::read_to_string(&path).unwrap();
        let err = add_edge(
            &path,
            Edge {
                from: "a".to_string(),
                to: "nope".to_string(),
                label: "x".to_string(),
                style: Style::Call,
                file: None,
                line: None,
            },
        );
        assert!(err.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn thirteenth_node_fails() {
        let dir = TempDir::new("thirteen");
        let path = dir.path("d.json");
        create(&path, "T").unwrap();
        for i in 0..12 {
            add_node(&path, node(&format!("n{}", i), "N")).unwrap();
        }
        let err = add_node(&path, node("n13", "N"));
        assert!(err.is_err());
        let text = err.unwrap_err().to_string();
        assert!(text.contains("at most 12 nodes"), "{}", text);
    }

    #[test]
    fn duplicate_node_id_fails() {
        let dir = TempDir::new("dup");
        let path = dir.path("d.json");
        create(&path, "T").unwrap();
        add_node(&path, node("api", "API")).unwrap();
        let err = add_node(&path, node("api", "API again"));
        assert!(err.is_err());
        let text = err.unwrap_err().to_string();
        assert!(text.contains("already exists"), "{}", text);
    }

    #[test]
    fn create_refuses_to_overwrite() {
        let dir = TempDir::new("overwrite");
        let path = dir.path("d.json");
        create(&path, "T").unwrap();
        assert!(create(&path, "T2").is_err());
    }
}
