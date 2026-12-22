use super::*;

const MULTICORE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<package schemaVersion="1.7.36">
  <vendor>Test</vendor>
  <name>Dual_DFP</name>
  <releases><release version="1.2.0"/><release version="1.1.0"/></releases>
  <devices>
    <family Dfamily="Dual Series" Dvendor="Example:99">
      <processor Pname="CM7" Dcore="Cortex-M7" Dfpu="DP_FPU"/>
      <processor Pname="CM4" Dcore="Cortex-M4" Dfpu="SP_FPU"/>
      <debug Pname="CM7" __ap="0" svd="CM7.svd"/>
      <debug Pname="CM4" __ap="3" svd="CM4.svd"/>
      <device Dname="DUAL745XI">
        <processor Pname="CM7" Dclock="480000000"/>
        <memory Pname="CM7" name="DTCM" access="rw" start="0x20000000" size="0x20000" default="1"/>
        <memory Pname="CM4" name="RAM_D2" access="rw" start="0x10000000" size="0x48000" default="1"/>
        <memory name="Flash" access="rx" start="0x08000000" size="0x200000" default="1" startup="1"/>
        <memory id="IRAM2" start="0x38000000" size="0x10000"/>
        <memory name="Periph" access="rwp" start="0x40000000" size="0x1000"/>
        <algorithm Pname="CM7" name="Flash/Algo.FLM" start="0x08000000" size="0x100000" RAMstart="0x20000000" RAMsize="0x8000" default="1"/>
        <algorithm Pname="CM4" name="Flash/Algo.FLM" start="0x08000000" size="0x100000" RAMstart="0x10000000" RAMsize="0x8000" default="1"/>
        <algorithm name="Flash/Dual_OPT.FLM" start="0x5200201C" size="0x2C" default="0"/>
        <variant Dvariant="DUAL745XIHx"/>
      </device>
    </family>
  </devices>
</package>
"#;

/// A temporary directory removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("dseg-pack-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture_flm() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixture/Keil.STM32F4xx_DFP/CMSIS/Flash/STM32F4xx_1024.FLM");
    std::fs::read(path).unwrap()
}

/// The multi-core description unpacked into a directory, with the fixture FLM as its
/// algorithm.
fn multicore_pack(dir: &Path) {
    std::fs::write(dir.join("Test.Dual_DFP.pdsc"), MULTICORE).unwrap();
    std::fs::create_dir_all(dir.join("Flash")).unwrap();
    std::fs::write(dir.join("Flash/Algo.FLM"), fixture_flm()).unwrap();
}

#[test]
fn levels_are_merged_into_each_device_and_variant() {
    let pack = pdsc::parse(MULTICORE).unwrap();
    assert_eq!(pack.id(), "Test.Dual_DFP 1.2.0");
    let names: Vec<&str> = pack.devices.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["DUAL745XI", "DUAL745XIHx"]);
    let device = &pack.devices[1];
    assert_eq!(device.parent.as_deref(), Some("DUAL745XI"));
    assert_eq!(device.vendor, "Example");
    let cores: Vec<(&str, &str, Option<u64>)> = device
        .processors
        .iter()
        .map(|p| (p.pname.as_str(), p.core.as_str(), p.clock))
        .collect();
    assert_eq!(
        cores,
        [
            ("CM7", "Cortex-M7", Some(480_000_000)),
            ("CM4", "Cortex-M4", None)
        ]
    );
    assert_eq!(device.memories.len(), 5);
    let iram = device.memories.iter().find(|m| m.name == "IRAM2").unwrap();
    assert!(iram.is_ram(), "old-style RAM ids are writable");
    assert_eq!(device.algorithms.len(), 3);
    let cm4 = device.debugs.iter().find(|d| d.pname == "CM4").unwrap();
    assert_eq!((cm4.ap, cm4.svd.as_deref()), (Some(3), Some("CM4.svd")));
}

#[test]
fn bad_descriptions_are_reported() {
    assert!(
        pdsc::parse("<package><devices><family><device/></family></devices></package>")
            .unwrap_err()
            .contains("Dname")
    );
    assert!(
        pdsc::parse("<notapackage/>")
            .unwrap_err()
            .contains("<package>")
    );
    let bad_number = MULTICORE.replace("0x200000\" default", "big\" default");
    assert!(
        pdsc::parse(&bad_number)
            .unwrap_err()
            .contains("not a number")
    );
}

#[test]
fn names_match_exactly_by_prefix_or_by_wildcard() {
    assert_eq!(rank("STM32F407VGTx", "stm32f407vgtx"), Some(Rank::Exact));
    assert_eq!(rank("STM32F407VGTx", "STM32F407VGT6"), Some(Rank::Exact));
    assert_eq!(rank("STM32F407VGTx", "STM32F407VG"), Some(Rank::Longer));
    assert_eq!(
        rank("STM32F407VG", "STM32F407VGT6TR"),
        Some(Rank::Shorter(4))
    );
    assert_eq!(rank("STM32F407VG", "STM32F407VE"), None);
    assert_eq!(
        rank("nRF52", "nRF52840"),
        None,
        "too short to stand for a part"
    );
    assert_eq!(rank("xyz123", "a"), None, "a leading x is not a wildcard");
}

#[test]
fn multi_core_devices_take_the_chosen_processors_memory_and_port() {
    let dir = TempDir::new("multicore");
    multicore_pack(&dir.0);
    let mut library = Library::new();
    library.add(&dir.0);

    let cm7 = library.find("DUAL745XIHx").unwrap();
    assert_eq!(cm7.name, "DUAL745XIHx:CM7");
    assert_eq!(cm7.core.as_deref(), Some("Cortex-M7"));
    assert_eq!(cm7.access_port, Some(0));
    assert_eq!(cm7.vendor.as_deref(), Some("Example"));
    assert_eq!(cm7.source, "CMSIS-Pack Test.Dual_DFP 1.2.0");
    assert_eq!(cm7.flash_algorithms.len(), 1);
    assert_eq!(cm7.flash_algorithms[0].ram_start, 0x2000_0000);
    let names: Vec<&str> = cm7.memory.iter().map(|m| m.name.as_str()).collect();
    assert!(
        names.contains(&"DTCM") && !names.contains(&"RAM_D2"),
        "{names:?}"
    );

    let cm4 = library.find("dual745xihx:cm4").unwrap();
    assert_eq!(cm4.access_port, Some(3));
    assert_eq!(cm4.core.as_deref(), Some("Cortex-M4"));
    assert_eq!(cm4.flash_algorithms[0].ram_start, 0x1000_0000);

    // The algorithm covers the first half of the flash; the rest stays flash with no
    // sectors, so it cannot be programmed by mistake.
    let flash: Vec<(u64, u64, Option<u32>)> = cm4
        .memory
        .iter()
        .filter(|m| m.kind == MemoryKind::Flash)
        .map(|m| (m.start, m.size, m.erase_size))
        .collect();
    assert_eq!(
        flash,
        [
            (0x0800_0000, 0x1_0000, Some(0x4000)),
            (0x0801_0000, 0x1_0000, Some(0x1_0000)),
            (0x0802_0000, 0xE_0000, Some(0x2_0000)),
            (0x0810_0000, 0x10_0000, None),
        ]
    );
    let periph = cm4.memory.iter().find(|m| m.name == "Periph").unwrap();
    assert_eq!(periph.kind, MemoryKind::Peripheral);

    // The option-byte algorithm is not used, and its range is guarded.
    assert_eq!(cm4.guarded.len(), 1);
    assert_eq!(cm4.guarded[0].start, 0x5200_201C);
    assert!(cm4.guarded[0].what.contains("option bytes"));

    let err = library.find("DUAL745XIHx:CM33").unwrap_err();
    assert!(err.to_string().contains("CM7, CM4"), "{err}");
}

#[test]
fn packs_read_from_zip_archives_too() {
    let dir = TempDir::new("zip");
    let flm = fixture_flm();
    let archive = archive::tests::build(&[
        ("Test.Dual_DFP.pdsc", MULTICORE.as_bytes(), true),
        ("Flash/Algo.FLM", &flm, true),
    ]);
    let path = dir.0.join("Test.Dual_DFP.1.2.0.pack");
    std::fs::write(&path, archive).unwrap();
    let pack = PackFile::open(&path).unwrap();
    assert_eq!(pack.pack().name, "Dual_DFP");
    assert_eq!(pack.read("flash/algo.flm").unwrap(), flm);
    let mut library = Library::new();
    library.add(&path);
    assert_eq!(library.find("DUAL745XI").unwrap().name, "DUAL745XI:CM7");
}

#[test]
fn pack_roots_are_scanned_for_the_newest_version() {
    let root = TempDir::new("root");
    for version in ["1.1.0", "1.10.0", "1.9.3"] {
        let dir = root.0.join("Test/Dual_DFP").join(version);
        std::fs::create_dir_all(&dir).unwrap();
        let text = MULTICORE.replace("1.2.0", version);
        std::fs::write(dir.join("Test.Dual_DFP.pdsc"), text).unwrap();
    }
    // The download cache and index are skipped.
    std::fs::create_dir_all(root.0.join(".Web")).unwrap();
    std::fs::write(root.0.join(".Web/Test.Dual_DFP.pdsc"), MULTICORE).unwrap();
    let mut library = Library::new();
    library.add(&root.0);
    let found = scan(&root.0);
    assert_eq!(found.len(), 1);
    assert!(found[0].to_string_lossy().contains("1.10.0"), "{found:?}");
    let devices = library.search("dual745", 10);
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0].pack, "Test.Dual_DFP 1.10.0");
    assert_eq!(devices[0].cores, ["CM7: Cortex-M7", "CM4: Cortex-M4"]);
    assert_eq!(devices[0].flash, 0x10_0000);
    assert_eq!(devices[0].ram, 0x2_0000 + 0x1_0000);
}

#[test]
fn missing_devices_name_the_pack_to_install() {
    let root = TempDir::new("hint");
    std::fs::create_dir_all(root.0.join(".Web")).unwrap();
    std::fs::write(root.0.join(".Web/Test.Dual_DFP.pdsc"), MULTICORE).unwrap();
    let mut library = Library::new();
    library.add(&root.0);
    let err = library.find("DUAL745XI").unwrap_err().to_string();
    assert!(
        err.contains("Test.Dual_DFP, which is not installed"),
        "{err}"
    );
    assert!(err.contains("cpackget add Test::Dual_DFP"), "{err}");
    let err = library.find("NOSUCHCHIP").unwrap_err().to_string();
    assert!(
        err.contains("no CMSIS-Pack describes \"NOSUCHCHIP\""),
        "{err}"
    );
}

#[test]
fn cortex_a_parts_are_refused() {
    let dir = TempDir::new("cortexa");
    let text = MULTICORE
        .replace("Cortex-M7", "Cortex-A7")
        .replace("Cortex-M4", "Cortex-A7");
    std::fs::write(dir.0.join("Test.Dual_DFP.pdsc"), text).unwrap();
    std::fs::create_dir_all(dir.0.join("Flash")).unwrap();
    std::fs::write(dir.0.join("Flash/Algo.FLM"), fixture_flm()).unwrap();
    let mut library = Library::new();
    library.add(&dir.0);
    let err = library.find("DUAL745XI").unwrap_err().to_string();
    assert!(err.contains("only Cortex-M"), "{err}");
}

const PACKAGES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<package schemaVersion="1.7.36">
  <vendor>Test</vendor>
  <name>Packages_DFP</name>
  <releases><release version="1.0.0"/></releases>
  <devices>
    <family Dfamily="Packages Series" Dvendor="Example:99">
      <processor Dcore="Cortex-M0+"/>
      <device Dname="PKG071RBTx">
        <memory name="Flash" access="rx" start="0x08000000" size="0x20000" default="1" startup="1"/>
        <memory name="SRAM" access="rwx" start="0x20000000" size="0x9000" default="1"/>
      </device>
      <device Dname="PKG071RBIx">
        <memory name="Flash" access="rx" start="0x08000000" size="0x20000" default="1" startup="1"/>
        <memory name="SRAM" access="rwx" start="0x20000000" size="0x9000" default="1"/>
      </device>
      <device Dname="PKG072RBTx">
        <memory name="Flash" access="rx" start="0x08000000" size="0x20000" default="1" startup="1"/>
        <memory name="SRAM" access="rwx" start="0x20000000" size="0x9000" default="1"/>
      </device>
      <device Dname="PKG072RBIx">
        <memory name="Flash" access="rx" start="0x08000000" size="0x20000" default="1" startup="1"/>
        <memory name="SRAM" access="rwx" start="0x20000000" size="0x4000" default="1"/>
      </device>
    </family>
  </devices>
</package>
"#;

#[test]
fn packages_of_one_die_answer_to_the_name_they_share() {
    let dir = TempDir::new("packages");
    std::fs::write(dir.0.join("Test.Packages_DFP.pdsc"), PACKAGES).unwrap();
    let mut library = Library::new();
    library.add(&dir.0);

    let chip = library.find("pkg071rb").unwrap();
    assert_eq!(chip.name, "PKG071RB");
    assert_eq!(chip.core.as_deref(), Some("Cortex-M0+"));
    assert_eq!(library.find("PKG071RBIx").unwrap().name, "PKG071RBIx");

    // These two differ in RAM, so the package matters.
    match library.find("PKG072RB") {
        Err(Error::Ambiguous { candidates, .. }) => {
            assert_eq!(candidates, ["PKG072RBIx", "PKG072RBTx"]);
        }
        other => panic!("expected an ambiguous name, got {other:?}"),
    }
}
