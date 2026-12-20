//! Reading pack descriptions (`.pdsc` files): the devices a pack supports and, for each,
//! its processors, memory, flash algorithms and debug access.
//!
//! Devices sit in a hierarchy of `family`, optional `subFamily`, `device` and optional
//! `variant` elements. Properties at each level apply to everything below it: memory and
//! algorithm elements add up, and `processor` and `debug` attributes are merged, a lower
//! level overriding a higher one. [`Pack::devices`] gives every device and variant with
//! its properties gathered from all its levels.
//!
//! The layout follows the Open-CMSIS-Pack specification
//! (<https://open-cmsis-pack.github.io/Open-CMSIS-Pack-Spec/main/html/pdsc_family_pg.html>).

use std::collections::BTreeMap;

use roxmltree::{Document, Node};

/// What a pack description says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pack {
    /// Pack vendor, such as `Keil`.
    pub vendor: String,
    /// Pack name, such as `STM32F4xx_DFP`.
    pub name: String,
    /// Newest release, such as `3.0.0`.
    pub version: String,
    /// Every device and variant.
    pub devices: Vec<Device>,
}

impl Pack {
    /// `Vendor.Name version`, as packs are usually named.
    pub fn id(&self) -> String {
        format!("{}.{} {}", self.vendor, self.name, self.version)
    }

    /// Every device and variant, by name.
    pub fn devices(&self) -> &[Device] {
        &self.devices
    }
}

/// One device or variant with every property its levels give it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Device {
    /// Device or variant name, such as `STM32F407VGTx`.
    pub name: String,
    /// For a variant, the device it belongs to.
    pub parent: Option<String>,
    /// Silicon vendor without its numeric code, such as `STMicroelectronics`.
    pub vendor: String,
    /// Family, such as `STM32F4 Series`.
    pub family: String,
    /// Sub-family, such as `STM32F407`.
    pub sub_family: Option<String>,
    /// The processors: one, or one per core of a multi-core device.
    pub processors: Vec<Processor>,
    /// Memory regions.
    pub memories: Vec<Memory>,
    /// Flash algorithms.
    pub algorithms: Vec<Algorithm>,
    /// Debug access, per processor.
    pub debugs: Vec<Debug>,
    /// ADIv5 access ports declared with `accessportV1`, as (`__apid`, index).
    pub access_ports: Vec<(u32, u8)>,
}

/// A processor (`processor` element).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Processor {
    /// Name within a multi-core device, such as `CM7`; empty for a single core.
    pub pname: String,
    /// Core, such as `Cortex-M4`.
    pub core: String,
    /// FPU: `0`, `1`, `SP_FPU`, `DP_FPU` or `NO_FPU`.
    pub fpu: Option<String>,
    /// TrustZone: `TZ` or `NO_TZ`.
    pub trustzone: Option<String>,
    /// Clock in Hz.
    pub clock: Option<u64>,
}

/// A memory region (`memory` element).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    /// Name, or the old-style `id` such as `IROM1`.
    pub name: String,
    /// Processor the region belongs to; empty for all.
    pub pname: String,
    /// First address.
    pub start: u64,
    /// Size in bytes.
    pub size: u64,
    /// Access letters, such as `rx` or `rwx`; derived from an old-style `id` when absent.
    pub access: String,
    /// Whether the region is used by default.
    pub default: bool,
    /// Whether the region holds the boot code.
    pub startup: bool,
    /// Name of a region this one aliases.
    pub alias: Option<String>,
}

impl Memory {
    /// Whether the region is writable RAM.
    pub fn is_ram(&self) -> bool {
        self.access.contains('w') && !self.access.contains('p')
    }

    /// Whether the region holds peripherals.
    pub fn is_peripheral(&self) -> bool {
        self.access.contains('p')
    }
}

/// A flash algorithm (`algorithm` element).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Algorithm {
    /// Path of the FLM file within the pack, such as `CMSIS/Flash/STM32F4xx_1024.FLM`.
    pub file: String,
    /// Processor the algorithm runs on; empty for all.
    pub pname: String,
    /// First address it programs.
    pub start: u64,
    /// Bytes it programs.
    pub size: u64,
    /// RAM it may use: start and size.
    pub ram: Option<(u64, u64)>,
    /// Whether tools use it by default.
    pub default: bool,
    /// Algorithm style: `Keil` (FLM) when absent.
    pub style: Option<String>,
}

/// Debug access for a processor (`debug` element).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Debug {
    /// Processor; empty for all.
    pub pname: String,
    /// ADIv5 access port index (`__ap`).
    pub ap: Option<u8>,
    /// Access port by its `accessportV1`/`accessportV2` id (`__apid`).
    pub apid: Option<u32>,
    /// Path of the SVD file within the pack.
    pub svd: Option<String>,
}

/// Reads a pack description.
pub fn parse(text: &str) -> Result<Pack, String> {
    let doc = Document::parse(text).map_err(|e| format!("not valid XML: {e}"))?;
    let root = doc.root_element();
    if root.tag_name().name() != "package" {
        return Err(format!(
            "the root element is <{}>, not <package>",
            root.tag_name().name()
        ));
    }
    let text_of = |name: &str| {
        child(root, name)
            .and_then(|n| n.text())
            .map(|t| t.trim().to_owned())
            .unwrap_or_default()
    };
    let version = child(root, "releases")
        .and_then(|r| r.children().find(|n| n.has_tag_name("release")))
        .and_then(|r| r.attribute("version"))
        .unwrap_or_default()
        .to_owned();
    let mut pack = Pack {
        vendor: text_of("vendor"),
        name: text_of("name"),
        version,
        devices: Vec::new(),
    };
    if let Some(devices) = child(root, "devices") {
        for family in devices.children().filter(|n| n.has_tag_name("family")) {
            let mut level = Level::default();
            level.add(family)?;
            let vendor = family
                .attribute("Dvendor")
                .unwrap_or_default()
                .split(':')
                .next()
                .unwrap_or_default()
                .to_owned();
            let family_name = family.attribute("Dfamily").unwrap_or_default().to_owned();
            let context = Context {
                vendor: &vendor,
                family: &family_name,
            };
            for node in family.children().filter(Node::is_element) {
                match node.tag_name().name() {
                    "subFamily" => {
                        let mut sub = level.clone();
                        sub.add(node)?;
                        let name = node.attribute("DsubFamily").map(str::to_owned);
                        for device in node.children().filter(|n| n.has_tag_name("device")) {
                            add_device(&mut pack.devices, &context, &name, &sub, device)?;
                        }
                    }
                    "device" => add_device(&mut pack.devices, &context, &None, &level, node)?,
                    _ => {}
                }
            }
        }
    }
    Ok(pack)
}

struct Context<'a> {
    vendor: &'a str,
    family: &'a str,
}

fn add_device(
    out: &mut Vec<Device>,
    context: &Context<'_>,
    sub_family: &Option<String>,
    parent: &Level,
    node: Node<'_, '_>,
) -> Result<(), String> {
    let name = node
        .attribute("Dname")
        .ok_or("a <device> element has no Dname")?
        .to_owned();
    let mut level = parent.clone();
    level.add(node)?;
    out.push(level.device(context, sub_family, &name, None));
    for variant in node.children().filter(|n| n.has_tag_name("variant")) {
        let Some(variant_name) = variant.attribute("Dvariant") else {
            continue;
        };
        let mut level = level.clone();
        level.add(variant)?;
        out.push(level.device(context, sub_family, variant_name, Some(&name)));
    }
    Ok(())
}

/// Properties gathered down the hierarchy.
#[derive(Clone, Debug, Default)]
struct Level {
    /// Processor attributes by `Pname` ("" for all processors).
    processors: BTreeMap<String, BTreeMap<String, String>>,
    /// Order in which processor names first appeared.
    processor_order: Vec<String>,
    /// Debug attributes by `Pname`.
    debugs: BTreeMap<String, BTreeMap<String, String>>,
    memories: Vec<Memory>,
    algorithms: Vec<Algorithm>,
    access_ports: Vec<(u32, u8)>,
}

impl Level {
    fn add(&mut self, node: Node<'_, '_>) -> Result<(), String> {
        for child in node.children().filter(Node::is_element) {
            match child.tag_name().name() {
                "processor" => {
                    let pname = child.attribute("Pname").unwrap_or_default().to_owned();
                    if !self.processor_order.contains(&pname) {
                        self.processor_order.push(pname.clone());
                    }
                    let entry = self.processors.entry(pname).or_default();
                    for a in child.attributes() {
                        entry.insert(a.name().to_owned(), a.value().to_owned());
                    }
                }
                "debug" => {
                    let pname = child.attribute("Pname").unwrap_or_default().to_owned();
                    let entry = self.debugs.entry(pname).or_default();
                    for a in child.attributes() {
                        entry.insert(a.name().to_owned(), a.value().to_owned());
                    }
                }
                "memory" => self.memories.push(memory(child)?),
                "algorithm" => self.algorithms.push(algorithm(child)?),
                "accessportV1" => {
                    let apid = child.attribute("__apid").and_then(parse_number);
                    let index = child.attribute("index").and_then(parse_number);
                    if let (Some(apid), Some(index)) = (apid, index) {
                        self.access_ports.push((apid as u32, index as u8));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn device(
        &self,
        context: &Context<'_>,
        sub_family: &Option<String>,
        name: &str,
        parent: Option<&str>,
    ) -> Device {
        // Attributes without a Pname apply to every processor.
        let common = self.processors.get("").cloned().unwrap_or_default();
        let processors = if self.processor_order.iter().any(|p| !p.is_empty()) {
            self.processor_order
                .iter()
                .filter(|p| !p.is_empty())
                .map(|pname| {
                    let mut attributes = common.clone();
                    attributes.extend(self.processors[pname].clone());
                    processor(pname, &attributes)
                })
                .collect()
        } else {
            vec![processor("", &common)]
        };
        let common_debug = self.debugs.get("").cloned().unwrap_or_default();
        let mut debugs = vec![debug("", &common_debug)];
        for (pname, attributes) in self.debugs.iter().filter(|(p, _)| !p.is_empty()) {
            let mut merged = common_debug.clone();
            merged.extend(attributes.clone());
            debugs.push(debug(pname, &merged));
        }
        Device {
            name: name.to_owned(),
            parent: parent.map(str::to_owned),
            vendor: context.vendor.to_owned(),
            family: context.family.to_owned(),
            sub_family: sub_family.clone(),
            processors,
            memories: self.memories.clone(),
            algorithms: self.algorithms.clone(),
            debugs,
            access_ports: self.access_ports.clone(),
        }
    }
}

fn processor(pname: &str, attributes: &BTreeMap<String, String>) -> Processor {
    Processor {
        pname: pname.to_owned(),
        core: attributes.get("Dcore").cloned().unwrap_or_default(),
        fpu: attributes.get("Dfpu").cloned(),
        trustzone: attributes.get("Dtz").cloned(),
        clock: attributes.get("Dclock").and_then(|c| parse_number(c)),
    }
}

fn debug(pname: &str, attributes: &BTreeMap<String, String>) -> Debug {
    Debug {
        pname: pname.to_owned(),
        ap: attributes
            .get("__ap")
            .and_then(|v| parse_number(v))
            .and_then(|v| u8::try_from(v).ok()),
        apid: attributes
            .get("__apid")
            .and_then(|v| parse_number(v))
            .and_then(|v| u32::try_from(v).ok()),
        svd: attributes.get("svd").cloned(),
    }
}

fn memory(node: Node<'_, '_>) -> Result<Memory, String> {
    let id = node.attribute("id");
    let name = node
        .attribute("name")
        .or(id)
        .ok_or("a <memory> element has neither a name nor an id")?
        .to_owned();
    let access = match (node.attribute("access"), id) {
        (Some(access), _) => access.to_owned(),
        // Old-style ids: IROM and EROM are read-only, IRAM and ERAM read-write.
        (None, Some(id)) if id.to_ascii_uppercase().contains("RAM") => "rwx".to_owned(),
        _ => "rx".to_owned(),
    };
    Ok(Memory {
        name,
        pname: node.attribute("Pname").unwrap_or_default().to_owned(),
        start: required_number(node, "start")?,
        size: required_number(node, "size")?,
        access,
        default: flag(node, "default"),
        startup: flag(node, "startup"),
        alias: node.attribute("alias").map(str::to_owned),
    })
}

fn algorithm(node: Node<'_, '_>) -> Result<Algorithm, String> {
    let file = node
        .attribute("name")
        .ok_or("an <algorithm> element has no name")?
        .to_owned();
    let ram = match (node.attribute("RAMstart"), node.attribute("RAMsize")) {
        (Some(start), Some(size)) => parse_number(start).zip(parse_number(size)),
        _ => None,
    };
    Ok(Algorithm {
        file,
        pname: node.attribute("Pname").unwrap_or_default().to_owned(),
        start: required_number(node, "start")?,
        size: required_number(node, "size")?,
        ram,
        default: flag(node, "default"),
        style: node.attribute("style").map(str::to_owned),
    })
}

fn child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children().find(|n| n.has_tag_name(name))
}

fn flag(node: Node<'_, '_>, name: &str) -> bool {
    matches!(node.attribute(name), Some("1" | "true"))
}

fn required_number(node: Node<'_, '_>, name: &str) -> Result<u64, String> {
    let value = node.attribute(name).ok_or_else(|| {
        format!(
            "a <{}> element has no {name} attribute",
            node.tag_name().name()
        )
    })?;
    parse_number(value).ok_or_else(|| {
        format!(
            "a <{}> element has {name}=\"{value}\", which is not a number",
            node.tag_name().name()
        )
    })
}

/// A decimal or `0x` hexadecimal number.
pub(crate) fn parse_number(text: &str) -> Option<u64> {
    let text = text.trim();
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(&hex.replace('_', ""), 16).ok(),
        None => text.parse().ok(),
    }
}
