//! ComfyUI-Inspired Multimodal Workflow DAG Engine for Kotoba Studio.
//!
//! Connects arbitrary multimodal models (Haru-4B Speech, Hy-MT2 Translate,
//! Qwen-Image-2.1 / Ideogram-4.6 DiT Image, TRELLIS.2-4B 3D Mesh, TTS Voice)
//! into a typed Directed Acyclic Graph (DAG):
//! 1. Validates typed port wires (`TEXT`, `AUDIO`, `IMAGE`, `LATENT`, `MESH_3D`, `VOICE`) & detects cycles.
//! 2. Topologically orders stages and computes deterministic upstream content hashes (ComfyUI cache).
//! 3. Plans sequential low-RAM execution across Leafcutter Tiers (`T1`–`T4`) with automatic
//!    evict-before-next barriers so models too large to fit simultaneously still execute within host RAM.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PortType {
    Text,
    Svg,
    Audio,
    Image,
    Mask,
    Latent,
    Mesh3d,
    Voice,
    Any,
}

impl PortType {
    /// ComfyUI 2026-12 (`#18719`, `#18748`, `#18777`) polymorphic `IMAGE` <-> `MASK` compatibility.
    pub fn accepts(self, incoming: PortType) -> bool {
        self == PortType::Any
            || incoming == PortType::Any
            || self == incoming
            || matches!(
                (self, incoming),
                (PortType::Image, PortType::Mask) | (PortType::Mask, PortType::Image)
            )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortSpec {
    pub name: String,
    pub port_type: PortType,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeTypeSpec {
    pub kind: String,
    pub title: String,
    pub category: String,
    pub default_model: String,
    pub is_safetensors: bool,
    pub full_ram_mb: u64,
    pub streamed_ram_mb: u64,
    pub inputs: Vec<PortSpec>,
    pub outputs: Vec<PortSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowNode {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    #[serde(default)]
    pub params: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowEdge {
    pub from_node: String,
    pub from_port: String,
    pub to_node: String,
    pub to_port: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowGraph {
    pub name: String,
    pub nodes: Vec<WorkflowNode>,
    pub edges: Vec<WorkflowEdge>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedNodeStage {
    pub step_index: usize,
    pub node_id: String,
    pub kind: String,
    pub title: String,
    pub model: String,
    pub leafcutter_tier: String,
    pub est_ram_mb: u64,
    pub unload_previous: bool,
    pub cache_signature: String,
    pub cached_hit: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowPlanReport {
    pub valid: bool,
    pub errors: Vec<String>,
    pub ordered_stages: Vec<PlannedNodeStage>,
    pub peak_ram_mb: u64,
    pub unstreamed_total_ram_mb: u64,
    pub available_ram_mb: u64,
    pub fits_with_leafcutter_streaming: bool,
}

/// Built-in multimodal node catalog spanning Speech, Translation, Diffusion DiT, 3D, and Output.
pub fn builtin_node_registry() -> Vec<NodeTypeSpec> {
    vec![
        NodeTypeSpec {
            kind: "TextPrompt".into(),
            title: "Text Prompt".into(),
            category: "Input".into(),
            default_model: "none".into(),
            is_safetensors: false,
            full_ram_mb: 16,
            streamed_ram_mb: 16,
            inputs: vec![],
            outputs: vec![PortSpec { name: "text".into(), port_type: PortType::Text }],
        },
        NodeTypeSpec {
            kind: "AudioInput".into(),
            title: "Audio / Mic WAV".into(),
            category: "Input".into(),
            default_model: "none".into(),
            is_safetensors: false,
            full_ram_mb: 32,
            streamed_ram_mb: 32,
            inputs: vec![],
            outputs: vec![PortSpec { name: "audio".into(), port_type: PortType::Audio }],
        },
        NodeTypeSpec {
            kind: "HaruDialogue".into(),
            title: "Haru-4B Speech Duplex".into(),
            category: "Audio / Speech".into(),
            default_model: "Haru-4B-Q8_0.gguf".into(),
            is_safetensors: false,
            full_ram_mb: 6400,
            streamed_ram_mb: 1950,
            inputs: vec![PortSpec { name: "audio".into(), port_type: PortType::Audio }],
            outputs: vec![
                PortSpec { name: "transcript".into(), port_type: PortType::Text },
                PortSpec { name: "reply_audio".into(), port_type: PortType::Audio },
            ],
        },
        NodeTypeSpec {
            kind: "HyMt2Translate".into(),
            title: "Hy-MT2-1.8B Translate".into(),
            category: "Language".into(),
            default_model: "Hy-MT2-1.8B-Q4_K_M.gguf".into(),
            is_safetensors: false,
            full_ram_mb: 1450,
            streamed_ram_mb: 580,
            inputs: vec![PortSpec { name: "text".into(), port_type: PortType::Text }],
            outputs: vec![PortSpec { name: "translated".into(), port_type: PortType::Text }],
        },
        NodeTypeSpec {
            kind: "UnlimitedSvg".into(),
            title: "Unlimited-SVG Vectorizer (DeepSeek-MoE)".into(),
            category: "Vector / SVG".into(),
            default_model: "baidu/Unlimited-SVG (model-00001-of-000001.safetensors)".into(),
            is_safetensors: true,
            full_ram_mb: 6800,
            streamed_ram_mb: 1150,
            inputs: vec![PortSpec { name: "prompt".into(), port_type: PortType::Text }],
            outputs: vec![
                PortSpec { name: "svg".into(), port_type: PortType::Svg },
                PortSpec { name: "xml_text".into(), port_type: PortType::Text },
            ],
        },
        NodeTypeSpec {
            kind: "QwenVlCond".into(),
            title: "Qwen-Image-2.1 Turbo Uncensored VL (--llm)".into(),
            category: "Image Diffusion".into(),
            default_model: "Qwen-Image-2.1-Turbo-Uncensored-AD-Q4_K.gguf".into(),
            is_safetensors: false,
            full_ram_mb: 5600,
            streamed_ram_mb: 1750,
            inputs: vec![PortSpec { name: "prompt".into(), port_type: PortType::Text }],
            outputs: vec![PortSpec { name: "cond_text".into(), port_type: PortType::Text }],
        },
        NodeTypeSpec {
            kind: "QwenImageDiT".into(),
            title: "Qwen-Image-2.1 Omni DiT".into(),
            category: "Image Diffusion".into(),
            default_model: "qwen-image-2.1-step90000-Q4_K_M.gguf".into(),
            is_safetensors: false,
            full_ram_mb: 7400,
            streamed_ram_mb: 2350,
            inputs: vec![PortSpec { name: "prompt".into(), port_type: PortType::Text }],
            outputs: vec![PortSpec { name: "image".into(), port_type: PortType::Image }],
        },
        NodeTypeSpec {
            kind: "IdeogramDiT".into(),
            title: "Ideogram-4.6 Flow DiT".into(),
            category: "Image Diffusion".into(),
            default_model: "Ideogram-4.6-dev-Q4_K_M.gguf".into(),
            is_safetensors: false,
            full_ram_mb: 5900,
            streamed_ram_mb: 2100,
            inputs: vec![PortSpec { name: "prompt".into(), port_type: PortType::Text }],
            outputs: vec![PortSpec { name: "image".into(), port_type: PortType::Image }],
        },
        NodeTypeSpec {
            kind: "Trellis3DMesh".into(),
            title: "TRELLIS.2-4B Image -> 3D (.glb)".into(),
            category: "3D Generation".into(),
            default_model: "TRELLIS.2-4B".into(),
            is_safetensors: true,
            full_ram_mb: 15400,
            streamed_ram_mb: 2850,
            inputs: vec![PortSpec { name: "image".into(), port_type: PortType::Image }],
            outputs: vec![PortSpec { name: "mesh".into(), port_type: PortType::Mesh3d }],
        },
        NodeTypeSpec {
            kind: "VoiceTtsOut".into(),
            title: "Voice / TTS Synthesizer".into(),
            category: "Audio / Speech".into(),
            default_model: "Haru-Voice-Codec".into(),
            is_safetensors: false,
            full_ram_mb: 620,
            streamed_ram_mb: 420,
            inputs: vec![PortSpec { name: "text".into(), port_type: PortType::Text }],
            outputs: vec![PortSpec { name: "audio".into(), port_type: PortType::Audio }],
        },
        NodeTypeSpec {
            kind: "ImageMaskOps".into(),
            title: "Image / Mask Invert & Size".into(),
            category: "Image / Mask".into(),
            default_model: "none".into(),
            is_safetensors: false,
            full_ram_mb: 16,
            streamed_ram_mb: 16,
            inputs: vec![PortSpec { name: "image".into(), port_type: PortType::Image }],
            outputs: vec![
                PortSpec { name: "image".into(), port_type: PortType::Image },
                PortSpec { name: "mask".into(), port_type: PortType::Mask },
            ],
        },
        NodeTypeSpec {
            kind: "PreviewOutput".into(),
            title: "Studio Output Sink".into(),
            category: "Output".into(),
            default_model: "none".into(),
            is_safetensors: false,
            full_ram_mb: 16,
            streamed_ram_mb: 16,
            inputs: vec![PortSpec { name: "input".into(), port_type: PortType::Any }],
            outputs: vec![],
        },
    ]
}

/// 4 ready-to-run ComfyUI-style multimodal workflow presets.
pub fn builtin_workflow_presets() -> Vec<WorkflowGraph> {
    vec![
        WorkflowGraph {
            name: "Multilingual Prompt -> DiT Image -> 3D GLB".into(),
            nodes: vec![
                WorkflowNode {
                    id: "n1".into(),
                    kind: "TextPrompt".into(),
                    x: 40.0,
                    y: 90.0,
                    params: HashMap::from([("text".into(), "A futuristic brass astrolabe on volcanic stone".into())]),
                },
                WorkflowNode {
                    id: "n2".into(),
                    kind: "HyMt2Translate".into(),
                    x: 290.0,
                    y: 90.0,
                    params: HashMap::from([("target_lang".into(), "English".into()), ("tier".into(), "T4".into())]),
                },
                WorkflowNode {
                    id: "n3".into(),
                    kind: "QwenImageDiT".into(),
                    x: 550.0,
                    y: 90.0,
                    params: HashMap::from([("steps".into(), "20".into()), ("cfg".into(), "4.0".into())]),
                },
                WorkflowNode {
                    id: "n4".into(),
                    kind: "Trellis3DMesh".into(),
                    x: 820.0,
                    y: 90.0,
                    params: HashMap::from([("format".into(), "glb".into()), ("stages".into(), "3".into())]),
                },
            ],
            edges: vec![
                WorkflowEdge { from_node: "n1".into(), from_port: "text".into(), to_node: "n2".into(), to_port: "text".into() },
                WorkflowEdge { from_node: "n2".into(), from_port: "translated".into(), to_node: "n3".into(), to_port: "prompt".into() },
                WorkflowEdge { from_node: "n3".into(), from_port: "image".into(), to_node: "n4".into(), to_port: "image".into() },
            ],
        },
        WorkflowGraph {
            name: "Speech -> Haru ASR -> Hy-MT2 Translate -> Spoken Dub".into(),
            nodes: vec![
                WorkflowNode {
                    id: "n1".into(),
                    kind: "AudioInput".into(),
                    x: 40.0,
                    y: 110.0,
                    params: HashMap::from([("source".into(), "mic_5s.wav".into())]),
                },
                WorkflowNode {
                    id: "n2".into(),
                    kind: "HaruDialogue".into(),
                    x: 280.0,
                    y: 110.0,
                    params: HashMap::from([("lang".into(), "auto".into())]),
                },
                WorkflowNode {
                    id: "n3".into(),
                    kind: "HyMt2Translate".into(),
                    x: 540.0,
                    y: 110.0,
                    params: HashMap::from([("target_lang".into(), "Japanese".into())]),
                },
                WorkflowNode {
                    id: "n4".into(),
                    kind: "VoiceTtsOut".into(),
                    x: 800.0,
                    y: 110.0,
                    params: HashMap::from([("voice".into(), "default".into())]),
                },
            ],
            edges: vec![
                WorkflowEdge { from_node: "n1".into(), from_port: "audio".into(), to_node: "n2".into(), to_port: "audio".into() },
                WorkflowEdge { from_node: "n2".into(), from_port: "transcript".into(), to_node: "n3".into(), to_port: "text".into() },
                WorkflowEdge { from_node: "n3".into(), from_port: "translated".into(), to_node: "n4".into(), to_port: "text".into() },
            ],
        },
        WorkflowGraph {
            name: "Fast Offline Text Translation (Live Leafcutter Hy-MT2)".into(),
            nodes: vec![
                WorkflowNode {
                    id: "n1".into(),
                    kind: "TextPrompt".into(),
                    x: 60.0,
                    y: 120.0,
                    params: HashMap::from([("text".into(), "Kotoba connects speech, image, and 3D models on low RAM.".into())]),
                },
                WorkflowNode {
                    id: "n2".into(),
                    kind: "HyMt2Translate".into(),
                    x: 360.0,
                    y: 120.0,
                    params: HashMap::from([("target_lang".into(), "Japanese".into()), ("tier".into(), "T2".into())]),
                },
                WorkflowNode {
                    id: "n3".into(),
                    kind: "PreviewOutput".into(),
                    x: 660.0,
                    y: 120.0,
                    params: HashMap::new(),
                },
            ],
            edges: vec![
                WorkflowEdge { from_node: "n1".into(), from_port: "text".into(), to_node: "n2".into(), to_port: "text".into() },
                WorkflowEdge { from_node: "n2".into(), from_port: "translated".into(), to_node: "n3".into(), to_port: "input".into() },
            ],
        },
        WorkflowGraph {
            name: "Prompt -> Unlimited-SVG Vector (<svg> MoE Stream)".into(),
            nodes: vec![
                WorkflowNode {
                    id: "n1".into(),
                    kind: "TextPrompt".into(),
                    x: 50.0,
                    y: 110.0,
                    params: HashMap::from([("text".into(), "Minimalist geometric crane logo in gold & indigo".into())]),
                },
                WorkflowNode {
                    id: "n2".into(),
                    kind: "UnlimitedSvg".into(),
                    x: 340.0,
                    y: 110.0,
                    params: HashMap::from([("res".into(), "1024x1024".into()), ("top_k_experts".into(), "6".into())]),
                },
                WorkflowNode {
                    id: "n3".into(),
                    kind: "PreviewOutput".into(),
                    x: 660.0,
                    y: 110.0,
                    params: HashMap::new(),
                },
            ],
            edges: vec![
                WorkflowEdge { from_node: "n1".into(), from_port: "text".into(), to_node: "n2".into(), to_port: "prompt".into() },
                WorkflowEdge { from_node: "n2".into(), from_port: "svg".into(), to_node: "n3".into(), to_port: "input".into() },
            ],
        },
    ]
}

/// Import a standard ComfyUI workflow JSON (`{ "nodes": [...], "links": [...] }`,
/// e.g. `Abiray/Ideogram-4.6-dev-GGUF/workflows/Ideogram_4.6_dev_GGUF_T2I_Workflow.json`)
/// into a native Kotoba `WorkflowGraph`.
pub fn import_comfyui_json(raw_json: &str) -> Result<WorkflowGraph, String> {
    let val: serde_json::Value =
        serde_json::from_str(raw_json).map_err(|e| format!("Invalid ComfyUI JSON: {e}"))?;
    let raw_nodes = val["nodes"]
        .as_array()
        .ok_or_else(|| "ComfyUI JSON missing 'nodes' array".to_string())?;

    let mut nodes = Vec::new();
    let mut has_prompt = false;
    let mut dit_id: Option<String> = None;
    let mut prompt_id: Option<String> = None;
    let mut out_id: Option<String> = None;

    for rn in raw_nodes {
        let id = format!("c{}", rn["id"].as_i64().unwrap_or(nodes.len() as i64 + 1));
        let ctype = rn["type"].as_str().unwrap_or("");
        let pos = rn["pos"].as_array();
        let x = pos.and_then(|p| p.first()).and_then(|v| v.as_f64()).unwrap_or(80.0) as f32;
        let y = pos.and_then(|p| p.get(1)).and_then(|v| v.as_f64()).unwrap_or(100.0) as f32;
        let mut params = HashMap::new();
        if let Some(wv) = rn["widgets_values"].as_array() {
            if let Some(first_str) = wv.iter().find_map(|v| v.as_str()) {
                params.insert("value".into(), first_str.to_string());
            }
        }

        let mapped_kind = match ctype {
            "CLIPTextEncode" | "PrimitiveString" | "Text Multiline" => {
                if !has_prompt {
                    has_prompt = true;
                    if let Some(v) = params.remove("value") {
                        params.insert("text".into(), v);
                    }
                    prompt_id = Some(id.clone());
                    Some("TextPrompt")
                } else {
                    None
                }
            }
            "UnetLoaderGGUF" => {
                let m = params.remove("value").unwrap_or_else(|| "Ideogram-4.6-dev-Q4_K_M.gguf".into());
                let kind = if m.to_lowercase().contains("qwen") {
                    "QwenImageDiT"
                } else {
                    "IdeogramDiT"
                };
                params.insert("model".into(), m);
                dit_id = Some(id.clone());
                Some(kind)
            }
            "CLIPLoader" | "CLIPLoaderGGUF" => {
                let m = params.remove("value").unwrap_or_default();
                if m.to_lowercase().contains("qwen") {
                    params.insert("model".into(), m);
                    Some("QwenVlCond")
                } else {
                    None
                }
            }
            "SaveImage" | "PreviewImage" => {
                out_id = Some(id.clone());
                Some("PreviewOutput")
            }
            "ImageInvert" | "Morphology" | "GetImageSize" | "MaskToImage" | "ImageToMask" => {
                Some("ImageMaskOps")
            }
            _ => None,
        };

        if let Some(kind) = mapped_kind {
            nodes.push(WorkflowNode {
                id,
                kind: kind.to_string(),
                x,
                y,
                params,
            });
        }
    }

    if nodes.is_empty() {
        return Err("No supported multimodal nodes found in ComfyUI JSON".into());
    }
    if prompt_id.is_none() {
        prompt_id = Some("c_prompt".into());
        nodes.insert(
            0,
            WorkflowNode {
                id: "c_prompt".into(),
                kind: "TextPrompt".into(),
                x: 40.0,
                y: 90.0,
                params: HashMap::from([("text".into(), "Imported ComfyUI prompt".into())]),
            },
        );
    }

    let mut edges = Vec::new();
    if let (Some(pid), Some(did)) = (&prompt_id, &dit_id) {
        edges.push(WorkflowEdge {
            from_node: pid.clone(),
            from_port: "text".into(),
            to_node: did.clone(),
            to_port: "prompt".into(),
        });
        if let Some(oid) = &out_id {
            edges.push(WorkflowEdge {
                from_node: did.clone(),
                from_port: "image".into(),
                to_node: oid.clone(),
                to_port: "input".into(),
            });
        }
    }

    Ok(WorkflowGraph {
        name: "Imported ComfyUI Workflow".into(),
        nodes,
        edges,
    })
}

fn fnv1a_hex(parts: &[&str]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in p.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Validate typed connections, detect cycles, compute ComfyUI-style deterministic cache hashes,
/// and assign every stage to Leafcutter T1–T4 within `available_ram_mb`.
pub fn plan_workflow(
    graph: &WorkflowGraph,
    available_ram_mb: u64,
    has_gpu: bool,
    known_cache: &HashMap<String, String>,
) -> WorkflowPlanReport {
    let registry: HashMap<String, NodeTypeSpec> = builtin_node_registry()
        .into_iter()
        .map(|s| (s.kind.clone(), s))
        .collect();

    let mut errors = Vec::new();
    if graph.nodes.is_empty() {
        errors.push("Workflow graph has no nodes.".into());
    }

    let mut node_map: HashMap<String, &WorkflowNode> = HashMap::new();
    for n in &graph.nodes {
        if node_map.insert(n.id.clone(), n).is_some() {
            errors.push(format!("Duplicate node id '{}'", n.id));
        }
        if !registry.contains_key(&n.kind) {
            errors.push(format!("Unknown node kind '{}' on node '{}'", n.kind, n.id));
        }
    }

    let mut indegree: HashMap<String, usize> = graph.nodes.iter().map(|n| (n.id.clone(), 0)).collect();
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    let mut incoming_edges: HashMap<String, Vec<&WorkflowEdge>> = HashMap::new();

    for e in &graph.edges {
        let (Some(src), Some(dst)) = (node_map.get(&e.from_node), node_map.get(&e.to_node)) else {
            errors.push(format!("Edge references missing node: {} -> {}", e.from_node, e.to_node));
            continue;
        };
        if let (Some(src_spec), Some(dst_spec)) = (registry.get(&src.kind), registry.get(&dst.kind)) {
            let out_p = src_spec.outputs.iter().find(|p| p.name == e.from_port);
            let in_p = dst_spec.inputs.iter().find(|p| p.name == e.to_port);
            match (out_p, in_p) {
                (None, _) => errors.push(format!("Node '{}' ({}) has no output port '{}'", src.id, src.kind, e.from_port)),
                (_, None) => errors.push(format!("Node '{}' ({}) has no input port '{}'", dst.id, dst.kind, e.to_port)),
                (Some(op), Some(ip)) if !ip.port_type.accepts(op.port_type) => {
                    errors.push(format!(
                        "Type mismatch on {} ({:?}) -> {} ({:?})",
                        src.id, op.port_type, dst.id, ip.port_type
                    ));
                }
                _ => {}
            }
        }
        *indegree.entry(e.to_node.clone()).or_insert(0) += 1;
        adj.entry(e.from_node.clone()).or_default().push(e.to_node.clone());
        incoming_edges.entry(e.to_node.clone()).or_default().push(e);
    }

    // Kahn's topological sort (preserves insertion tie-break order)
    let mut queue: VecDeque<String> = graph
        .nodes
        .iter()
        .filter(|n| indegree.get(&n.id).copied().unwrap_or(0) == 0)
        .map(|n| n.id.clone())
        .collect();
    let mut topo = Vec::with_capacity(graph.nodes.len());
    while let Some(nid) = queue.pop_front() {
        topo.push(nid.clone());
        if let Some(neighbors) = adj.get(&nid) {
            for nxt in neighbors {
                if let Some(d) = indegree.get_mut(nxt) {
                    *d -= 1;
                    if *d == 0 {
                        queue.push_back(nxt.clone());
                    }
                }
            }
        }
    }
    if topo.len() != graph.nodes.len() {
        errors.push("Cycle detected in workflow graph (must be a DAG).".into());
    }

    if !errors.is_empty() {
        return WorkflowPlanReport {
            valid: false,
            errors,
            ordered_stages: vec![],
            peak_ram_mb: 0,
            unstreamed_total_ram_mb: 0,
            available_ram_mb,
            fits_with_leafcutter_streaming: false,
        };
    }

    let safe_budget = available_ram_mb.saturating_sub(512);
    let unstreamed_total: u64 = topo
        .iter()
        .filter_map(|id| node_map.get(id).and_then(|n| registry.get(&n.kind)))
        .filter(|s| s.default_model != "none")
        .map(|s| s.full_ram_mb)
        .sum();
    let sequential_unload = unstreamed_total > safe_budget;

    let mut sig_map: HashMap<String, String> = HashMap::new();
    let mut ordered_stages = Vec::with_capacity(topo.len());
    let mut peak_ram_mb = 0u64;
    let mut seen_heavy_model = false;

    for (idx, nid) in topo.iter().enumerate() {
        let node = node_map[nid];
        let spec = &registry[&node.kind];
        let mut sorted_params: Vec<(&String, &String)> = node.params.iter().collect();
        sorted_params.sort_by_key(|(k, _)| *k);
        let param_blob = sorted_params
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");

        let mut up_sigs: Vec<String> = incoming_edges
            .get(nid)
            .into_iter()
            .flatten()
            .map(|e| format!("{}:{}>{}", e.from_port, sig_map.get(&e.from_node).cloned().unwrap_or_default(), e.to_port))
            .collect();
        up_sigs.sort();
        let up_blob = up_sigs.join("|");
        let sig = fnv1a_hex(&[&node.kind, &param_blob, &up_blob]);
        sig_map.insert(nid.clone(), sig.clone());

        let model = node
            .params
            .get("model")
            .cloned()
            .unwrap_or_else(|| spec.default_model.clone());

        let (tier, stage_ram) = if spec.default_model == "none" {
            ("Host Memory (0 Model RAM)".to_string(), spec.full_ram_mb)
        } else if spec.full_ram_mb <= safe_budget {
            let t = if has_gpu {
                "Leafcutter T4 (Vulkan GPU)"
            } else if spec.is_safetensors {
                "Leafcutter T3 (SafeTensors)"
            } else {
                "Leafcutter T1 (Fast CPU)"
            };
            (t.to_string(), spec.full_ram_mb)
        } else if spec.is_safetensors {
            (
                "Leafcutter T3 (Multi-Volume SafeTensors Stream)".to_string(),
                spec.streamed_ram_mb,
            )
        } else {
            (
                "Leafcutter T2 (O_DIRECT GGUF Layer Stream)".to_string(),
                spec.streamed_ram_mb,
            )
        };

        let is_heavy = spec.default_model != "none";
        let unload_prev = is_heavy && seen_heavy_model && sequential_unload;
        if is_heavy {
            seen_heavy_model = true;
        }
        peak_ram_mb = peak_ram_mb.max(stage_ram);

        ordered_stages.push(PlannedNodeStage {
            step_index: idx + 1,
            node_id: nid.clone(),
            kind: node.kind.clone(),
            title: spec.title.clone(),
            model,
            leafcutter_tier: tier,
            est_ram_mb: stage_ram,
            unload_previous: unload_prev,
            cached_hit: known_cache.contains_key(&sig),
            cache_signature: sig,
        });
    }

    WorkflowPlanReport {
        valid: true,
        errors: vec![],
        ordered_stages,
        peak_ram_mb,
        unstreamed_total_ram_mb: unstreamed_total,
        available_ram_mb,
        fits_with_leafcutter_streaming: peak_ram_mb <= available_ram_mb,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_oversized_multimodal_dag_with_leafcutter_streaming() {
        let preset = &builtin_workflow_presets()[0]; // Prompt -> Hy-MT2 -> Qwen-Image -> TRELLIS 3D
        let plan = plan_workflow(preset, 6000, true, &HashMap::new());
        assert!(plan.valid, "errors: {:?}", plan.errors);
        assert_eq!(plan.ordered_stages.len(), 4);
        assert!(plan.unstreamed_total_ram_mb > 20_000);
        assert!(plan.peak_ram_mb <= 3000);
        assert!(plan.fits_with_leafcutter_streaming);
        assert!(plan.ordered_stages[2].unload_previous);
        assert!(plan.ordered_stages[3].unload_previous);
    }

    #[test]
    fn rejects_incompatible_ports_and_cycles() {
        let bad_port = WorkflowGraph {
            name: "Bad Wire".into(),
            nodes: vec![
                WorkflowNode { id: "a".into(), kind: "TextPrompt".into(), x: 0.0, y: 0.0, params: HashMap::new() },
                WorkflowNode { id: "b".into(), kind: "Trellis3DMesh".into(), x: 0.0, y: 0.0, params: HashMap::new() },
            ],
            edges: vec![
                // Text -> Image port must fail validation!
                WorkflowEdge { from_node: "a".into(), from_port: "text".into(), to_node: "b".into(), to_port: "image".into() },
            ],
        };
        let rep = plan_workflow(&bad_port, 8000, false, &HashMap::new());
        assert!(!rep.valid);
        assert!(rep.errors.iter().any(|e| e.contains("Type mismatch")));
    }

    #[test]
    fn comfy_cache_hits_on_unchanged_upstream_nodes() {
        let mut g = builtin_workflow_presets()[2].clone();
        let p1 = plan_workflow(&g, 8000, true, &HashMap::new());
        let mut cache = HashMap::new();
        for st in &p1.ordered_stages {
            cache.insert(st.cache_signature.clone(), "ok".into());
        }
        // Modify only downstream node n2 -> n1 must still be a cache hit!
        g.nodes[1].params.insert("target_lang".into(), "French".into());
        let p2 = plan_workflow(&g, 8000, true, &cache);
        assert!(p2.ordered_stages[0].cached_hit);
        assert!(!p2.ordered_stages[1].cached_hit);
    }

    #[test]
    fn imports_ideogram_comfyui_workflow_json() {
        let comfy = r#"{
            "nodes": [
                { "id": 1, "type": "UnetLoaderGGUF", "pos": [40, 40], "widgets_values": ["Ideogram-4.6-dev-Q4_K_M.gguf"] },
                { "id": 2, "type": "CLIPTextEncode", "pos": [40, 180], "widgets_values": ["cinematic neon street in rain"] },
                { "id": 9, "type": "SaveImage", "pos": [680, 120], "widgets_values": ["kotoba_out"] }
            ],
            "links": []
        }"#;
        let g = import_comfyui_json(comfy).expect("comfy import");
        let plan = plan_workflow(&g, 4096, true, &HashMap::new());
        assert!(plan.valid, "errors: {:?}", plan.errors);
        assert!(g.nodes.iter().any(|n| n.kind == "IdeogramDiT"));
        assert!(plan.fits_with_leafcutter_streaming);
    }

    #[test]
    fn comfyui_mask_image_polymorphism_and_ops_import() {
        assert!(PortType::Image.accepts(PortType::Mask));
        assert!(PortType::Mask.accepts(PortType::Image));
        assert!(!PortType::Text.accepts(PortType::Mask));
        let comfy = r#"{
            "nodes": [
                { "id": 1, "type": "UnetLoaderGGUF", "pos": [40, 40], "widgets_values": ["qwen-image-2.1-step90000-Q4_K_M.gguf"] },
                { "id": 5, "type": "ImageInvert", "pos": [340, 80], "widgets_values": [] },
                { "id": 9, "type": "SaveImage", "pos": [680, 120], "widgets_values": ["out"] }
            ],
            "links": []
        }"#;
        let g = import_comfyui_json(comfy).expect("mask ops import");
        assert!(g.nodes.iter().any(|n| n.kind == "ImageMaskOps"));
    }
}
