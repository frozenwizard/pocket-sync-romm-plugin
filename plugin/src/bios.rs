//! BIOS files: which ones the Pocket's games need, whether each is on the Pocket already, and which
//! of RomM's firmware files each one is. See Architecture.md, section 9.5, and
//! docs/developer/research/pocket-cores.md.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::card::{BiosFile, FileError, NEO_GEO_PLATFORM};
use crate::hash::Fingerprint;
use crate::manifest::Manifest;
use crate::plan::OnCard;
use crate::platforms;
use crate::romm::Firmware;

/// The SHA-1 of the Neo Geo Pocket's BIOS, MAME's `ngp_bios.ngp`.
const NGP_BIOS: &str = "2f6429b68446536d8b03f35d02f1e98beb6460a0";

/// The SHA-1 of the Neo Geo Pocket Color's BIOS, MAME's `ngpcbios.rom`.
const NGPC_BIOS: &str = "edc13192054a59be49c6d55f83b70e2510968e86";

/// The BIOS files the plugin knows: the Pocket platform whose folder each is in, its name as the
/// cores spell it, and the SHA-1s of the dumps it takes. RomM names them as they were uploaded, so
/// these are found by SHA-1 alone. Where each comes from is in
/// docs/developer/research/pocket-cores.md.
const KNOWN: &[(&str, &str, &[&str])] = &[
    (
        "gb",
        "dmg_bios.bin",
        &["4ed31ec6b0b175bb109c0eb5fd3d193da823339f"],
    ),
    (
        "gbc",
        "gbc_bios.bin",
        &["1293d68bf9643bc4f36954c1e80e38f39864528d"],
    ),
    (
        "gba",
        "gba_bios.bin",
        &["300c20df6731a33952ded8c436f7f186d25d3492"],
    ),
    (
        "coleco",
        "coleco.bin",
        &["45bedc4cbdeac66c7df59e9e599195c778d86a92"],
    ),
    // janisc.NGPC: the Color BIOS, then the first model's.
    ("ngpc", "boot0.rom", &[NGPC_BIOS]),
    ("ngpc", "boot1.rom", &[NGP_BIOS]),
    // jotego's cores: made with the MRA tool, but each is the plain BIOS dump.
    ("jtngp", "ngp.rom", &[NGP_BIOS]),
    ("jtngpc", "ngpc.rom", &[NGPC_BIOS]),
    (
        NEO_GEO_PLATFORM,
        "uni-bios_4_0.rom",
        &["938a0bda7d9a357240718c2cec319878d36b8f72"],
    ),
    (
        NEO_GEO_PLATFORM,
        "000-lo.lo",
        &["5992277debadeb64d1c1c64b0a92d9293eaf7e4a"],
    ),
    (
        NEO_GEO_PLATFORM,
        "sfix.sfix",
        &["fd4a618cdcdbf849374f0a50dd8efe9dbab706c3"],
    ),
];

/// MAME's zip of the Neo Geo's BIOS files, usually the only place RomM has them. RomM doesn't list
/// what's in it (docs/developer/research/neo-geo.md).
const NEO_GEO_ZIP: &str = "neogeo.zip";

/// The Neo Geo's BIOS files in `NEO_GEO_ZIP`, by name, with the MD5 of the dump the core takes: the
/// same dumps as in `KNOWN`. MD5 is what the plugin computes of a file as it unzips it.
const IN_NEO_GEO_ZIP: &[(&str, &str)] = &[
    ("uni-bios_4_0.rom", "4f0aeda8d2d145f596826b62d563c4ef"),
    ("000-lo.lo", "fc7599f3f871578fe9a0453662d1c966"),
    ("sfix.sfix", "aa2b5d0eae4158ffc0d7d63481c7830b"),
];

/// The size of each file in `IN_NEO_GEO_ZIP`.
const NEO_GEO_BIOS_SIZE: u64 = 131_072;

/// What to do with a BIOS file the Pocket's games need.
#[derive(Debug, PartialEq)]
pub enum Plan {
    /// Copy it: it isn't on the Pocket.
    Add,
    /// Copy it again: the plugin put it on the Pocket, but it's gone.
    ReAdd,
    /// Nothing: something is at its path, whether the plugin put it there or not. Something the
    /// plugin didn't put there is never replaced (Architecture §13, rule 1). Repair says so only
    /// of the plugin's own file, read back and found to be the one it wrote.
    OnPocket,
    /// Repair: the plugin put it on the Pocket, but it isn't the file it wrote. RomM's copy replaces
    /// it, unless it's identical to RomM's copy already.
    Damaged,
    /// Repair: something the manifest doesn't record is at its path. It's adopted when it's
    /// identical to RomM's copy, and otherwise left alone.
    Unrecorded,
    /// Repair: the plugin put it on the Pocket, but it can't be read back to check it.
    NotReadBack(FileError),
}

/// Why none of RomM's firmware files is copied as a BIOS file.
#[derive(Debug, PartialEq)]
pub enum NotFound {
    /// RomM has no file it could be.
    NotInRomm,
    /// The plugin knows the BIOS file, and RomM has files with its name, but none is a dump the
    /// core is known to take. Holds their names, each once.
    NotKnown(Vec<String>),
    /// The plugin doesn't know the BIOS file, and RomM has different files with its name. Holds
    /// each as `<system>/<name>`, as RomM keeps them.
    Several(Vec<String>),
}

/// The BIOS files of `bios_files` whose platform is one of `platforms`, the platforms of the games
/// on the Pocket, in the order given, each path once.
pub fn needed<'a>(bios_files: &'a [BiosFile], platforms: &BTreeSet<String>) -> Vec<&'a BiosFile> {
    let mut paths = BTreeSet::new();
    bios_files
        .iter()
        .filter(|bios| platforms.contains(&bios.platform))
        .filter(|bios| paths.insert(bios.path.as_str()))
        .collect()
}

/// What to do with the BIOS file at `path`. `card` says what's on the card, and for Repair, reads
/// the plugin's own BIOS file back to check it.
pub fn plan(path: &str, manifest: &Manifest, card: &impl OnCard) -> Plan {
    let recorded = manifest.bios_file(path);
    if !card.has(path) {
        return match recorded {
            Some(_) => Plan::ReAdd,
            None => Plan::Add,
        };
    }
    if !card.reads_back() {
        return Plan::OnPocket;
    }
    let Some(record) = recorded else {
        return Plan::Unrecorded;
    };
    match card.holds(path, &record.fingerprint()) {
        Ok(true) => Plan::OnPocket,
        Ok(false) => Plan::Damaged,
        Err(error) => Plan::NotReadBack(error),
    }
}

/// Whether the plugin knows BIOS file `bios`: then it's found by SHA-1, and RomM's systems aren't
/// needed to find it.
pub fn is_known(bios: &BiosFile) -> bool {
    known_dumps(bios).is_some()
}

/// The SHA-1s of the dumps BIOS file `bios` takes, when the plugin knows it.
fn known_dumps(bios: &BiosFile) -> Option<&'static [&'static str]> {
    KNOWN
        .iter()
        .find(|(platform, name, _)| {
            *platform == bios.platform && name.eq_ignore_ascii_case(&bios.name)
        })
        .map(|(_, _, dumps)| *dumps)
}

/// The dump of BIOS file `bios` that MAME's `neogeo.zip` holds, when it's one of the Neo Geo's.
pub fn in_neo_geo_zip(bios: &BiosFile) -> Option<Fingerprint> {
    let mut dumps = IN_NEO_GEO_ZIP.iter();
    let (_, md5) = dumps
        .find(|(name, _)| name.eq_ignore_ascii_case(&bios.name))
        .filter(|_| bios.platform == NEO_GEO_PLATFORM)?;
    Some(Fingerprint {
        size: NEO_GEO_BIOS_SIZE,
        md5: (*md5).into(),
    })
}

/// The `neogeo.zip` in `firmware` on one of `systems`, the RomM systems the Pocket's Neo Geo games
/// are on, by RomM's ID: the one on the system with the lowest ID, of several.
pub fn neo_geo_zip<'a>(
    firmware: &'a [Firmware],
    systems: &BTreeMap<u64, String>,
) -> Option<&'a Firmware> {
    firmware
        .iter()
        .filter(|file| !file.missing_from_fs && systems.contains_key(&file.platform_id))
        .filter(|file| file.file_name.eq_ignore_ascii_case(NEO_GEO_ZIP))
        .min_by_key(|file| (file.platform_id, file.id))
}

/// RomM's firmware file that BIOS file `bios` is, of `firmware`. A BIOS file the plugin knows is
/// the file with the SHA-1 of a dump it takes, whatever its name or system. Any other is the file
/// with its name, ignoring case, on a RomM system whose games go to its platform: `systems` gives
/// each system's name by RomM's ID for it, and is only read for such a file. Of several that are
/// the same file, it's the one with the lowest ID. Files RomM's last scan couldn't find are left
/// out, since they can't be downloaded.
pub fn find<'a>(
    bios: &BiosFile,
    firmware: &'a [Firmware],
    systems: &HashMap<u64, String>,
) -> Result<&'a Firmware, NotFound> {
    let present = || firmware.iter().filter(|file| !file.missing_from_fs);
    let named = |file: &&Firmware| file.file_name.eq_ignore_ascii_case(&bios.name);
    if let Some(dumps) = known_dumps(bios) {
        let takes = |file: &&Firmware| {
            let sha1 = file.sha1_hash.as_deref().unwrap_or_default();
            dumps.iter().any(|dump| dump.eq_ignore_ascii_case(sha1))
        };
        if let Some(dump) = present().filter(takes).min_by_key(|file| file.id) {
            return Ok(dump);
        }
        let mut names: Vec<String> = Vec::new();
        for file in present().filter(named) {
            if !names.contains(&file.file_name) {
                names.push(file.file_name.clone());
            }
        }
        return Err(match names.is_empty() {
            true => NotFound::NotInRomm,
            false => NotFound::NotKnown(names),
        });
    }
    let platform_systems = platforms::systems_for(&bios.platform);
    let system_of = |file: &Firmware| systems.get(&file.platform_id).map(String::as_str);
    let mut candidates: Vec<&Firmware> = present()
        .filter(named)
        .filter(|file| system_of(file).is_some_and(|system| platform_systems.contains(&system)))
        .collect();
    candidates.sort_by_key(|file| file.id);
    let Some(first) = candidates.first() else {
        return Err(NotFound::NotInRomm);
    };
    // Copies of one file have the same size and MD5. Without an MD5, only a file on its own counts.
    let same = |file: &&Firmware| {
        first.md5_hash.is_some()
            && (file.file_size_bytes, &file.md5_hash) == (first.file_size_bytes, &first.md5_hash)
    };
    if candidates.len() == 1 || candidates.iter().all(same) {
        return Ok(first);
    }
    let names = candidates.iter().map(|file| {
        let system = system_of(file).unwrap_or_default();
        format!("{system}/{}", file.file_name)
    });
    Err(NotFound::Several(names.collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::md5;
    use crate::manifest::BiosRecord;
    use crate::plan::FakeCard;

    const DMG_BOOT: &str = "4ed31ec6b0b175bb109c0eb5fd3d193da823339f";

    fn bios(platform: &str, name: &str) -> BiosFile {
        BiosFile {
            platform: platform.into(),
            name: name.into(),
            path: format!("Assets/{platform}/common/{name}"),
        }
    }

    /// RomM's firmware file `id`, on RomM system `system_id`, with `sha1` and an MD5 made from it.
    fn firmware(id: u64, system_id: u64, name: &str, sha1: &str) -> Firmware {
        Firmware {
            id,
            platform_id: system_id,
            file_name: name.into(),
            file_size_bytes: 256,
            md5_hash: Some(format!("{:0>32}", &sha1[..sha1.len().min(32)])),
            sha1_hash: Some(sha1.into()),
            missing_from_fs: false,
        }
    }

    /// RomM's systems: `gb` is 3, `gamegear` 4, `neo-geo-pocket` 5 and `neo-geo-pocket-color` 6.
    fn systems() -> HashMap<u64, String> {
        [
            (3, "gb"),
            (4, "gamegear"),
            (5, "neo-geo-pocket"),
            (6, "neo-geo-pocket-color"),
        ]
        .into_iter()
        .map(|(id, slug)| (id, slug.to_string()))
        .collect()
    }

    #[test]
    fn the_bios_files_needed_are_those_for_the_games_platforms_each_once() {
        let files = [
            bios("jtngpc", "ngpc.rom"),
            bios("jtpatreon", "crtcfg.bin"),
            bios("gba", "gba_bios.bin"),
            bios("gba", "gba_bios.bin"),
            bios("gb", "dmg_bios.bin"),
        ];
        let platforms = BTreeSet::from(["jtngpc".to_string(), "gba".into()]);
        let needed = needed(&files, &platforms);
        let paths: Vec<_> = needed.iter().map(|bios| bios.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "Assets/jtngpc/common/ngpc.rom",
                "Assets/gba/common/gba_bios.bin"
            ]
        );
        assert_eq!(
            super::needed(&files, &BTreeSet::new()),
            [] as [&BiosFile; 0]
        );
    }

    #[test]
    fn a_bios_file_is_copied_unless_something_is_at_its_path() {
        let path = "Assets/gb/common/dmg_bios.bin";
        let mut manifest = Manifest::new("c1a2");
        assert_eq!(plan(path, &manifest, &|_: &str| false), Plan::Add);
        // The user's own file, or the plugin's.
        assert_eq!(plan(path, &manifest, &|_: &str| true), Plan::OnPocket);
        let record = BiosRecord {
            size: 256,
            md5: "32fbbd84168d3482956eb3c5051637f5".into(),
            romm_firmware_id: 6,
            romm_file_name: "dmg_boot.bin".into(),
            romm_file_md5: None,
        };
        manifest.record_bios_file(path, record);
        assert_eq!(plan(path, &manifest, &|_: &str| true), Plan::OnPocket);
        assert_eq!(plan(path, &manifest, &|_: &str| false), Plan::ReAdd);
    }

    #[test]
    fn repair_reads_back_the_plugins_own_bios_file_and_spots_one_it_doesnt_record() {
        let path = "Assets/gb/common/dmg_bios.bin";
        let mut manifest = Manifest::new("c1a2");
        let written: &[(&str, &[u8])] = &[(path, b"the BIOS")];
        let card = FakeCard::with(written);
        assert_eq!(plan(path, &manifest, &card), Plan::Unrecorded);
        let record = BiosRecord {
            size: 8,
            md5: md5(b"the BIOS"),
            romm_firmware_id: 6,
            romm_file_name: "dmg_boot.bin".into(),
            romm_file_md5: None,
        };
        manifest.record_bios_file(path, record);
        assert_eq!(plan(path, &manifest, &card), Plan::OnPocket);
        let damaged = [(path, b"the BIOT" as &[u8])];
        let damaged = FakeCard::with(&damaged);
        assert_eq!(plan(path, &manifest, &damaged), Plan::Damaged);
        let unread = plan(path, &manifest, &FakeCard::unreadable(written));
        assert_eq!(unread, Plan::NotReadBack(FakeCard::error()));
    }

    #[test]
    fn a_known_bios_file_is_found_by_its_dump_whatever_romm_calls_it_or_files_it_under() {
        let firmware = [
            firmware(9, 4, "BIOS.gb", DMG_BOOT),
            firmware(7, 3, "gb_bios.bin", DMG_BOOT),
            firmware(8, 3, "dmg_bios.bin", "aaaa"),
        ];
        let found = find(&bios("gb", "dmg_bios.bin"), &firmware, &HashMap::new());
        assert_eq!(found.map(|file| file.id), Ok(7));
    }

    #[test]
    fn a_known_bios_file_never_takes_another_dump_with_its_name() {
        let firmware = [
            firmware(8, 3, "DMG_BIOS.bin", "aaaa"),
            firmware(9, 4, "dmg_bios.bin", "bbbb"),
            firmware(10, 3, "dmg_bios.bin", "cccc"),
        ];
        let found = find(&bios("gb", "dmg_bios.bin"), &firmware, &systems());
        let names = vec!["DMG_BIOS.bin".to_string(), "dmg_bios.bin".into()];
        assert_eq!(found, Err(NotFound::NotKnown(names)));
        let found = find(&bios("gb", "dmg_bios.bin"), &[], &systems());
        assert_eq!(found, Err(NotFound::NotInRomm));
    }

    #[test]
    fn the_neo_geo_pocket_bios_is_found_for_janiscs_core_and_jotegos() {
        let firmware = [
            firmware(1, 5, "[BIOS] SNK Neo Geo Pocket.bin", NGP_BIOS),
            firmware(2, 6, "[BIOS] SNK Neo Geo Pocket Color.bin", NGPC_BIOS),
        ];
        let found = |platform, name| find(&bios(platform, name), &firmware, &HashMap::new());
        assert_eq!(found("jtngp", "ngp.rom").map(|file| file.id), Ok(1));
        assert_eq!(found("jtngpc", "ngpc.rom").map(|file| file.id), Ok(2));
        assert_eq!(found("ngpc", "boot0.rom").map(|file| file.id), Ok(2));
        assert_eq!(found("ngpc", "boot1.rom").map(|file| file.id), Ok(1));
    }

    #[test]
    fn an_unknown_bios_file_is_found_by_name_on_a_system_for_its_platform() {
        let firmware = [
            firmware(3, 4, "lynxboot.img", "aaaa"),
            firmware(4, 5, "LYNXBOOT.IMG", "bbbb"),
        ];
        let jtngp = bios("jtngp", "lynxboot.img");
        assert!(!is_known(&jtngp));
        let found = find(&jtngp, &firmware, &systems());
        assert_eq!(found.map(|file| file.id), Ok(4));
        // Game Gear's file isn't for the Game Boy.
        let found = find(&bios("gb", "lynxboot.img"), &firmware, &systems());
        assert_eq!(found, Err(NotFound::NotInRomm));
    }

    #[test]
    fn of_several_files_with_an_unknown_bios_files_name_only_copies_of_one_are_taken() {
        let same = [
            firmware(6, 6, "bios.bin", "aaaa"),
            firmware(5, 5, "bios.bin", "aaaa"),
        ];
        let jtngpc = bios("jtngpc", "bios.bin");
        assert_eq!(find(&jtngpc, &same, &systems()).map(|file| file.id), Ok(5));
        let different = [
            firmware(6, 6, "bios.bin", "aaaa"),
            firmware(5, 5, "bios.bin", "bbbb"),
        ];
        let names = vec![
            "neo-geo-pocket/bios.bin".to_string(),
            "neo-geo-pocket-color/bios.bin".into(),
        ];
        assert_eq!(
            find(&jtngpc, &different, &systems()),
            Err(NotFound::Several(names))
        );
    }

    #[test]
    fn a_file_romms_last_scan_couldnt_find_is_never_taken() {
        let mut gone = firmware(5, 3, "dmg_boot.bin", DMG_BOOT);
        gone.missing_from_fs = true;
        let listed = [gone, firmware(9, 3, "gb_bios.bin", DMG_BOOT)];
        let found = find(&bios("gb", "dmg_bios.bin"), &listed, &HashMap::new());
        assert_eq!(found.map(|file| file.id), Ok(9));
        let mut gone = firmware(4, 5, "extra.bin", "aaaa");
        gone.missing_from_fs = true;
        let listed = [gone];
        let found = find(&bios("jtngp", "extra.bin"), &listed, &systems());
        assert_eq!(found, Err(NotFound::NotInRomm));
    }

    #[test]
    fn one_file_with_an_unknown_bios_files_name_is_taken_even_without_an_md5() {
        let mut extra = firmware(4, 5, "extra.bin", "aaaa");
        extra.md5_hash = None;
        let listed = [extra];
        let found = find(&bios("jtngp", "extra.bin"), &listed, &systems());
        assert_eq!(found.map(|file| file.id), Ok(4));
    }

    #[test]
    fn every_known_bios_file_has_a_sha1_for_each_dump() {
        for (platform, name, dumps) in KNOWN {
            assert!(!dumps.is_empty(), "{platform}/{name}");
            for dump in *dumps {
                let hex = dump
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase());
                assert!(dump.len() == 40 && hex, "{platform}/{name}: {dump}");
            }
        }
    }

    #[test]
    fn each_neo_geo_bios_file_in_the_zip_is_known() {
        for (name, md5) in IN_NEO_GEO_ZIP {
            let bios = bios(NEO_GEO_PLATFORM, name);
            assert!(is_known(&bios), "{name}");
            assert_eq!(in_neo_geo_zip(&bios).unwrap().md5, *md5);
        }
        assert_eq!(in_neo_geo_zip(&bios("gb", "dmg_bios.bin")), None);
    }

    #[test]
    fn the_neo_geo_zip_is_the_one_on_the_games_system() {
        let gone = Firmware {
            missing_from_fs: true,
            ..firmware(1, 41, "neogeo.zip", "a")
        };
        // 11 is another system, such as arcade.
        let all = [
            gone,
            firmware(2, 11, "neogeo.zip", "a"),
            firmware(3, 42, "neogeo.zip", "a"),
            firmware(4, 41, "NeoGeo.zip", "a"),
            firmware(5, 41, "other.zip", "a"),
        ];
        let on = |ids: &[u64]| {
            let systems = ids.iter().map(|id| (*id, String::new())).collect();
            neo_geo_zip(&all, &systems).map(|zip| zip.id)
        };
        assert_eq!(on(&[42]), Some(3));
        assert_eq!(on(&[42, 41]), Some(4));
        assert_eq!(on(&[43]), None);
    }
}
