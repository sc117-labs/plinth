//! The community Basalt-Ada fork (`KurrynDev13/Basalt-Ada`) for NVIDIA Ada cards (RTX 40, sm_89).
//!
//! It is a drop-in build of the same engine protocol and `.basalt` format (verified statically against
//! official Basalt 0.12.0: same `serve --config` CLI, config version 2 keys Plinth writes, HTTP API and
//! container VERSION=3 / LEGACY_VERSION=2), but it is a separate engine identity because its release
//! packages, its kernel target (Ada only), its GitHub repository and its update chain are its own.
//!
//! Plinth has **not** verified this fork on a real RTX 40 card. Only static comparison and `--version`/
//! `--help` were checked while adding it; installation and model startup remain untested on hardware.

use plinth_core::msg::{Code, Coded};

use crate::hardware::HardwareFacts;
use crate::hwclass::{HwClass, NvidiaGen};
use crate::qwen4::Gate;
use crate::types::{Backend, ModelFiles};

use super::notice::is_gguf_input;

pub const REPO: &str = "KurrynDev13/Basalt-Ada";
pub const REPO_URL: &str = "https://github.com/KurrynDev13/Basalt-Ada";
pub const WHAT: &str = "the GGUF files converted to a .basalt pack for the community Ada build";

/// Ada cards only (compute capability 8.9, RTX 40). CUDA 13 with the same R580 floor as the fork's README.
pub(crate) const GATE: Gate = Gate {
    engine: "Basalt-Ada",
    packages: &[(Backend::Cuda13, Some((580, 0)))],
    cards: &[HwClass::Nvidia(NvidiaGen::Ada)],
    cards_label: "NVIDIA Ada cards (compute capability 8.9: RTX 40)",
};

/// The public README and release archive of this release, pinned only for recognizing an unpacked
/// folder. The archive checksum used for install/update is never this table: it is read from GitHub's
/// official API at the moment of the operation.
pub(crate) const RELEASE_EXE_PINS: &[(&str, u64, &str)] = &[
    (
        "v0.12.0-ada.2",
        184_175_104,
        "8cef9778b4e4698e8cfad1e1ecdb80589351b9c94c565ce7017caacbc16f8078",
    ),
    (
        "v0.12.0-ada.2",
        202_693_152,
        "350dc6f5a3a4b17815978a921e02ee7c62a25842779890740b2d25e856f25c50",
    ),
];

/// Test-only pin for a fixture Ada release folder; compiled out of release builds.
#[cfg(test)]
pub(crate) const FIXTURE_EXE: &[u8] = b"fixture-basalt-ada-exe";
#[cfg(test)]
pub(crate) const FIXTURE_PIN: (&str, u64, &str) = (
    "v0.12.0-ada.2",
    22,
    "0881ee8925eee8d12883df26524ee05829d81b194b870485f598c2a987d232a8",
);

/// Whether `version` is a Basalt-Ada release tag (`vX.Y.Z-ada.N`).
pub fn valid_tag(tag: &str) -> bool {
    let Some(rest) = tag.strip_prefix('v') else {
        return false;
    };
    let Some((base, ada)) = rest.split_once("-ada.") else {
        return false;
    };
    let Some((major, tail)) = base.split_once('.') else {
        return false;
    };
    let Some((minor, patch)) = tail.split_once('.') else {
        return false;
    };
    let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    numeric(major) && numeric(minor) && numeric(patch) && !patch.contains('.') && numeric(ada)
}

/// The upstream banner version of an Ada release tag (`v0.12.0-ada.2` -> `v0.12.0`), because the
/// fork's `basalt --version` reports the upstream engine version it was rebased on.
pub fn base_version(tag: &str) -> &str {
    tag.split_once("-ada.").map_or(tag, |(base, _)| base)
}

/// The files the Ada release folder must have beside `bin/basalt.exe`. It ships the converter itself
/// (`tools/convert` + `tools/*.py`), which the official 0.12.0 archive does not, so this also keeps
/// the two packages from being recognised as one another.
pub fn layout_ok(root: &std::path::Path) -> bool {
    root.join("serve").join("__init__.py").is_file()
        && root.join("tools").join("model_file.py").is_file()
        && root
            .join("data")
            .join("profiles")
            .join("qwen4exp-40x256.prof")
            .is_file()
        && root
            .join("tools")
            .join("convert")
            .join("convert.py")
            .is_file()
        && root
            .join("data")
            .join("draft-vocab")
            .join("qwen4-mtp.txt")
            .is_file()
}

/// The source path of one converter file inside an unpacked Ada release (`tools/convert/...` or `tools/...`).
pub fn converter_source(root: &std::path::Path, file: &str) -> Option<std::path::PathBuf> {
    ["tools/convert", "tools"]
        .iter()
        .map(|d| root.join(d).join(file))
        .find(|p| p.is_file())
}

/// All the converter files and the draft vocabulary exist in an unpacked Ada release.
pub fn has_bundled_converter(root: &std::path::Path) -> bool {
    super::CONVERTER_FILES
        .iter()
        .all(|f| converter_source(root, f).is_some())
        && root
            .join("data")
            .join("draft-vocab")
            .join("qwen4-mtp.txt")
            .is_file()
}

/// Whether an installed Ada build declares it can run this hardware: the Ada gate and CUDA 13 package.
pub fn offered_on(hw: &HardwareFacts) -> bool {
    GATE.package(hw) == Some(Backend::Cuda13)
}

/// The conversion notice for the Ada fork: the same CPU conversion caveat as official Basalt, without
/// claiming Blackwell hardware and stating that Plinth has not verified this community build on RTX 40.
pub fn gguf_notices(model: &ModelFiles) -> Vec<Coded> {
    if !is_gguf_input(model) {
        return Vec::new();
    }
    vec![Coded::new(Code::BasaltAdaGgufCompat)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::EngineAdapter;
    use crate::basalt::{detect_ada_release_with, detect_release_with, BasaltAdapter};
    use crate::hardware::{GpuFacts, GpuVendor};
    use crate::library::Library;
    use crate::types::SupportLevel;
    use std::collections::BTreeMap;

    fn hw(name: &str, vendor: GpuVendor, cc: Option<(u32, u32)>) -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts {
                name: name.into(),
                vendor,
                vram_total_mib: 24_563,
                vram_free_mib: None,
                compute_capability: cc,
                driver_version: Some("621.47".into()),
                uuid: None,
            }],
            ram_total_bytes: 64 << 30,
            ram_free_bytes: None,
        }
    }

    fn release_folder(dir: &std::path::Path, exe: &[u8], bundled: bool) -> std::path::PathBuf {
        for d in ["bin", "serve", "tools", "data/profiles"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        std::fs::write(dir.join("bin/basalt.exe"), exe).unwrap();
        std::fs::write(dir.join("serve/__init__.py"), "x").unwrap();
        std::fs::write(
            dir.join("tools/model_file.py"),
            "VERSION = 3\nLEGACY_VERSION = 2\n",
        )
        .unwrap();
        std::fs::write(dir.join("data/profiles/qwen4exp-40x256.prof"), "p").unwrap();
        if bundled {
            std::fs::create_dir_all(dir.join("tools/convert")).unwrap();
            std::fs::create_dir_all(dir.join("data/draft-vocab")).unwrap();
            std::fs::write(dir.join("tools/convert/convert.py"), "# ada").unwrap();
            std::fs::write(dir.join("data/draft-vocab/qwen4-mtp.txt"), "0\n").unwrap();
        }
        dir.to_path_buf()
    }

    #[test]
    fn ada_is_offered_only_on_ada_and_official_basalt_stays_unchanged() {
        let lib = Library::new(tempfile::tempdir().unwrap().keep());
        let ada = BasaltAdapter::new_ada(lib.clone());
        let rtx4090 = hw("NVIDIA GeForce RTX 4090", GpuVendor::Nvidia, Some((8, 9)));
        let s = ada.probe_support(&rtx4090);
        assert_ne!(s.level, SupportLevel::Unsupported, "{:?}", s.reasons);
        assert!(
            s.reasons.iter().any(|r| r.contains(REPO))
                && s.reasons.iter().any(|r| r.contains("not verified")),
            "{:?}",
            s.reasons
        );
        for other in [
            hw(
                "NVIDIA GeForce RTX 5070 Ti",
                GpuVendor::Nvidia,
                Some((12, 0)),
            ),
            hw("NVIDIA GeForce RTX 3080", GpuVendor::Nvidia, Some((8, 6))),
            hw(
                "NVIDIA GeForce RTX 2080 Ti",
                GpuVendor::Nvidia,
                Some((7, 5)),
            ),
            hw("AMD Radeon RX 7900 XTX", GpuVendor::Amd, None),
            hw("Intel Arc Pro B70 Graphics", GpuVendor::Intel, None),
            HardwareFacts::default(),
        ] {
            let s = ada.probe_support(&other);
            assert_eq!(
                s.level,
                SupportLevel::Unsupported,
                "{}: {:?}",
                other.primary_gpu().map_or("no card", |g| &g.name),
                s.reasons
            );
        }
        // The official adapter is untouched: Ada still gets its RTX 50 refusal, Blackwell still works.
        let official = BasaltAdapter::new(lib);
        let refused = official.probe_support(&rtx4090);
        assert_eq!(refused.level, SupportLevel::Unsupported);
        assert!(
            refused
                .reasons
                .iter()
                .any(|r| r.contains("compiled only for RTX 50-series cards")),
            "{:?}",
            refused.reasons
        );
        assert_ne!(
            official
                .probe_support(&hw(
                    "NVIDIA GeForce RTX 5070 Ti",
                    GpuVendor::Nvidia,
                    Some((12, 0))
                ))
                .level,
            SupportLevel::Unsupported
        );
    }

    #[test]
    fn ada_install_plan_and_project_seat_exist_only_on_ada() {
        let lib = Library::new(tempfile::tempdir().unwrap().keep());
        let rtx4090 = hw("NVIDIA GeForce RTX 4090", GpuVendor::Nvidia, Some((8, 9)));
        let blackwell = hw(
            "NVIDIA GeForce RTX 5070 Ti",
            GpuVendor::Nvidia,
            Some((12, 0)),
        );
        let ada =
            crate::install::plan_install_for(&lib, crate::EngineId::BasaltAda, &rtx4090).unwrap();
        assert!(
            ada.items.iter().any(|i| i.name == "engine"
                && i.assets
                    .iter()
                    .any(|a| a.name == crate::assets::basalt_ada_release_asset().name)),
            "{:?}",
            ada.items
        );
        let note = ada.note.unwrap_or_default();
        assert!(
            note.contains(REPO)
                && note.contains("not verified")
                && note.contains("RTX 40")
                && note.contains("GitHub"),
            "{note}"
        );
        let not_ada =
            crate::install::plan_install_for(&lib, crate::EngineId::BasaltAda, &blackwell).unwrap();
        assert!(
            !not_ada.items.iter().any(|i| i.name == "engine"),
            "no Ada package on a non-Ada card"
        );
        let official_on_ada =
            crate::install::plan_install_for(&lib, crate::EngineId::Basalt, &rtx4090).unwrap();
        assert!(
            !official_on_ada.items.iter().any(|i| i.name == "engine"),
            "official Basalt stays off Ada"
        );
        let official_on_blackwell =
            crate::install::plan_install_for(&lib, crate::EngineId::Basalt, &blackwell).unwrap();
        assert!(official_on_blackwell
            .items
            .iter()
            .any(|i| i.name == "engine"
                && i.assets
                    .iter()
                    .any(|a| a.name == crate::assets::basalt_release_asset().name)));
    }

    #[test]
    fn official_and_ada_packages_never_recognise_each_other() {
        let t = tempfile::tempdir().unwrap();
        let official_exe = b"official-exe-bytes";
        let ada_exe = FIXTURE_EXE;
        let official_root = release_folder(&t.path().join("official"), official_exe, false);
        let ada_root = release_folder(&t.path().join("ada"), ada_exe, true);
        let pin = |version: &str, bytes: &[u8]| {
            (
                version.to_string(),
                bytes.len() as u64,
                plinth_core::hash::sha256_bytes(bytes),
            )
        };
        let (ov, osz, osha) = pin("v0.7.2", official_exe);
        let (av, asz, asha) = pin("v0.12.0-ada.2", ada_exe);
        let op = [(ov.as_str(), osz, osha.as_str())];
        let ap = [(av.as_str(), asz, asha.as_str())];
        assert!(
            detect_release_with(&official_root, &official_root.join("bin/basalt.exe"), &op)
                .is_some()
        );
        assert!(
            detect_ada_release_with(&ada_root, &ada_root.join("bin/basalt.exe"), &ap).is_some()
        );
        // Real different package exes/hashes and layouts: neither route takes the other's folder.
        assert!(detect_ada_release_with(
            &official_root,
            &official_root.join("bin/basalt.exe"),
            &ap
        )
        .is_none());
        assert!(detect_release_with(&ada_root, &ada_root.join("bin/basalt.exe"), &op).is_none());
        // Even a matching exe pin cannot cross the layout: official has no bundled converter; Ada requires it.
        let ada_custom = [(av.as_str(), asz, asha.as_str())];
        assert!(
            detect_release_with(&ada_root, &ada_root.join("bin/basalt.exe"), &ada_custom).is_none()
        );
        let official_custom = [(ov.as_str(), osz, osha.as_str())];
        assert!(detect_ada_release_with(
            &official_root,
            &official_root.join("bin/basalt.exe"),
            &official_custom
        )
        .is_none());
    }

    #[test]
    fn ada_and_official_use_separate_folders_active_pointers_and_pack_identities() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        std::fs::create_dir_all(lib.engines_dir(crate::EngineId::Basalt)).unwrap();
        std::fs::create_dir_all(lib.engines_dir(crate::EngineId::BasaltAda)).unwrap();
        assert_ne!(
            lib.engines_dir(crate::EngineId::Basalt),
            lib.engines_dir(crate::EngineId::BasaltAda)
        );
        crate::active::write(
            &lib,
            crate::EngineId::Basalt,
            "v0.12.0-cuda13",
            None,
            "official",
        )
        .unwrap();
        crate::active::write(
            &lib,
            crate::EngineId::BasaltAda,
            "v0.12.0-ada.2-cuda13",
            None,
            "ada",
        )
        .unwrap();
        assert_eq!(
            crate::active::read(&lib, crate::EngineId::Basalt)
                .unwrap()
                .active,
            "v0.12.0-cuda13"
        );
        assert_eq!(
            crate::active::read(&lib, crate::EngineId::BasaltAda)
                .unwrap()
                .active,
            "v0.12.0-ada.2-cuda13"
        );
        let conv = t.path().join("conv");
        std::fs::create_dir_all(&conv).unwrap();
        for f in crate::basalt::CONVERTER_FILES {
            let p = conv.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, format!("# {f}")).unwrap();
        }
        let build = |engine: crate::EngineId, version: &str| crate::types::InstalledBuild {
            build: crate::types::BuildRef {
                engine,
                version: version.into(),
                backend: Backend::Cuda13,
            },
            root: t.path().to_path_buf(),
            bin_dir: t.path().to_path_buf(),
            server_exe: t.path().join("basalt.exe"),
            mode: crate::types::InstallMode::Referenced,
            commit: None,
            components: BTreeMap::from([("converter_dir".to_string(), conv.clone())]),
        };
        let inputs_ada = BasaltAdapter::new_ada(lib.clone())
            .pack_inputs(&build(crate::EngineId::BasaltAda, "v0.12.0-ada.2"))
            .unwrap();
        let inputs_official = BasaltAdapter::new(lib.clone())
            .pack_inputs(&build(crate::EngineId::Basalt, "v0.12.0-ada.2"))
            .unwrap();
        assert_eq!(inputs_ada.engine_id, "basalt_ada");
        assert_eq!(inputs_official.engine_id, "basalt");
    }

    #[test]
    fn ada_release_tags_parse_and_keep_their_banner_base() {
        assert!(valid_tag("v0.12.0-ada.2"));
        assert!(valid_tag("v0.11.0-ada.4"));
        assert!(!valid_tag("v0.12.0"));
        assert!(!valid_tag("v0.12.0-ada."));
        assert!(!valid_tag("v0.12.0-ada.x"));
        assert_eq!(base_version("v0.12.0-ada.2"), "v0.12.0");
        assert_eq!(base_version("v0.12.0"), "v0.12.0");
    }

    #[test]
    fn the_fixture_pin_names_the_ada_exe_for_the_layout_tests() {
        assert_eq!(FIXTURE_EXE.len() as u64, FIXTURE_PIN.1);
        assert_eq!(plinth_core::hash::sha256_bytes(FIXTURE_EXE), FIXTURE_PIN.2);
    }
}
