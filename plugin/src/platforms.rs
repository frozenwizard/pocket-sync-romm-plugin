//! RomM's systems, and the Pocket platforms that play their games. See Architecture.md, section
//! 9.1, and docs/developer/research/pocket-cores.md.

use std::fmt;

use crate::card::{Core, Extensions};

/// Each RomM system the plugin syncs, and the Pocket platforms that play its games, in the order
/// they're tried.
const SYSTEMS: &[(&str, &[&str])] = &[
    ("gb", &["gb"]),
    ("gbc", &["gbc"]),
    ("gba", &["gba"]),
    ("nes", &["nes"]),
    ("famicom", &["nes"]),
    ("fds", &["nes"]),
    ("snes", &["snes"]),
    ("sfam", &["snes"]),
    ("satellaview", &["snes"]),
    ("n64", &["n64"]),
    ("nds", &["nds"]),
    ("virtualboy", &["virtualboy"]),
    ("pokemon-mini", &["poke_mini"]),
    ("genesis", &["genesis"]),
    ("sega32", &["32x"]),
    ("sms", &["sms"]),
    ("gamegear", &["gg"]),
    ("sg1000", &["sg1000"]),
    ("tg16", &["pce"]),
    ("supergrafx", &["pce"]),
    // Neo Geo Pocket has two families of cores, with different platforms. A Color core plays the
    // first model's games too.
    ("neo-geo-pocket", &["ngpc", "jtngp", "jtngpc"]),
    ("neo-geo-pocket-color", &["ngpc", "jtngpc"]),
    ("wonderswan", &["wonderswan"]),
    ("wonderswan-color", &["wonderswan"]),
    ("atari2600", &["2600"]),
    ("atari5200", &["5200"]),
    ("atari7800", &["7800"]),
    ("lynx", &["lynx"]),
    ("jaguar", &["jaguar"]),
    ("colecovision", &["coleco"]),
    ("intellivision", &["intv"]),
    ("odyssey-2", &["odyssey2"]),
    ("vectrex", &["vectrex"]),
    ("fairchild-channel-f", &["channel_f"]),
    ("arcadia-2001", &["arcadia"]),
    ("adventure-vision", &["avision"]),
    ("creativision", &["creativision"]),
    ("gamate", &["gamate"]),
    ("game-dot-com", &["gamecom"]),
    ("supervision", &["supervision"]),
    ("mega-duck-slash-cougar-boy", &["mega_duck"]),
    ("astrocade", &["astrocade"]),
    ("rca-studio-ii", &["studio2"]),
    ("vc-4000", &["vc4000"]),
    ("interton-vc-4000", &["vc4000"]),
    ("videobrain", &["videobrain"]),
    ("arduboy", &["arduboy"]),
];

/// Each Pocket platform in `SYSTEMS`, and the extensions of its games, used when its installed
/// cores list none (ColecoVision's lists none) or it has no core.
const EXTENSIONS: &[(&str, &[&str])] = &[
    ("gb", &["gb"]),
    ("gbc", &["gbc", "gb"]),
    ("gba", &["gba"]),
    ("nes", &["nes", "fds"]),
    ("snes", &["sfc", "smc", "bs"]),
    ("n64", &["z64"]),
    ("nds", &["nds"]),
    ("virtualboy", &["vb"]),
    ("poke_mini", &["min"]),
    ("genesis", &["md", "gen", "bin", "smd"]),
    ("32x", &["32x"]),
    ("sms", &["sms"]),
    ("gg", &["gg"]),
    ("sg1000", &["sg"]),
    ("pce", &["pce", "sgx"]),
    ("ngpc", &["ngp", "ngc"]),
    ("jtngp", &["ngp", "ngc"]),
    ("jtngpc", &["ngp", "ngc"]),
    ("wonderswan", &["ws", "wsc"]),
    ("2600", &["a26", "bin"]),
    ("5200", &["a52", "bin"]),
    ("7800", &["a78", "bin"]),
    ("lynx", &["lnx"]),
    ("jaguar", &["j64"]),
    ("coleco", &["col", "rom", "bin"]),
    ("intv", &["int", "bin", "rom"]),
    ("odyssey2", &["bin"]),
    ("vectrex", &["vec"]),
    ("channel_f", &["bin"]),
    ("arcadia", &["bin"]),
    ("avision", &["bin"]),
    ("creativision", &["bin", "rom"]),
    ("gamate", &["bin"]),
    ("gamecom", &["tgc", "bin"]),
    ("supervision", &["sv", "bin"]),
    ("mega_duck", &["bin"]),
    ("astrocade", &["bin"]),
    ("studio2", &["bin"]),
    ("vc4000", &["bin", "rom"]),
    ("videobrain", &["bin"]),
    ("arduboy", &["hex"]),
];

/// RomM's systems for Neo Geo games, whose files are chosen through the Neo Geo core's instance
/// JSONs (Architecture §9.6), not as the games of `SYSTEMS` are.
const NEO_GEO_SYSTEMS: [&str; 2] = ["neogeoaes", "neogeomvs"];

/// Whether games of RomM system `system` are Neo Geo games.
pub fn is_neo_geo(system: &str) -> bool {
    NEO_GEO_SYSTEMS.contains(&system)
}

/// Pocket platforms with cores that also take the files of a RomM system `SYSTEMS` puts on another:
/// a Game Boy Color core plays `.gb` files (docs/developer/research/pocket-cores.md).
const ALSO_PLAYED: &[(&str, &str)] = &[
    ("gb", "gbc"),
    ("gbc", "gb"),
    ("sms", "sg1000"),
    ("32x", "genesis"),
    ("7800", "atari2600"),
];

/// The Pocket platforms that play the games of RomM system `system`, or `None` when the plugin
/// doesn't sync it.
fn platforms_of(system: &str) -> Option<&'static [&'static str]> {
    let synced = SYSTEMS.iter().find(|(synced, _)| *synced == system);
    synced.map(|(_, platforms)| *platforms)
}

/// Whether a core that plays `platforms` may have played a game of RomM system `system`, or, when
/// they aren't known, whether the plugin syncs `system`.
pub fn may_play(platforms: Option<&[String]>, system: &str) -> bool {
    let Some(on) = platforms_of(system) else {
        return false;
    };
    platforms.is_none_or(|platforms| {
        platforms.iter().any(|platform| {
            on.contains(&platform.as_str()) || ALSO_PLAYED.contains(&(platform.as_str(), system))
        })
    })
}

/// Where a game goes on the Pocket.
#[derive(Debug, PartialEq)]
pub struct Target {
    /// Its Pocket platform: the game goes in `Assets/<platform>/common/`.
    pub platform: &'static str,
    /// The file extensions the platform's games take, as its cores write them.
    pub extensions: Vec<String>,
}

/// For the log: `gba (.gba, .rom)`.
impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} ({})", self.platform, dotted(&self.extensions))
    }
}

/// `extensions` for the log: `.gba, .rom`.
pub fn dotted(extensions: &[String]) -> String {
    let extensions: Vec<_> = extensions
        .iter()
        .map(|extension| format!(".{extension}"))
        .collect();
    extensions.join(", ")
}

/// Why a game has no place on the Pocket.
#[derive(Debug, PartialEq)]
pub enum NoTarget {
    /// The plugin doesn't sync the game's RomM system.
    NotSynced,
    /// No core on the Pocket plays the game's Pocket platform, which this holds.
    NoCore(&'static str),
}

/// The Pocket platforms the Pocket's cores play, and whether games for the rest are copied too.
pub struct Platforms {
    /// The extensions each played platform's games take: those its cores list, which may be none.
    played: Extensions,
    copy_without_core: bool,
}

impl Platforms {
    /// The platforms `cores` play. With `copy_without_core`, games for platforms no core plays are
    /// copied too.
    pub fn new(cores: &[Core], copy_without_core: bool) -> Self {
        let mut played = Extensions::default();
        for core in cores {
            for platform in &core.platforms {
                let listed = core.extensions.get(platform).unwrap_or_default();
                played.add(platform, listed.iter().cloned());
            }
        }
        Platforms {
            played,
            copy_without_core,
        }
    }

    /// Where a game of RomM system `system` goes: the first of its Pocket platforms a core plays,
    /// or, when games without a core are copied too, its first.
    pub fn target(&self, system: &str) -> Result<Target, NoTarget> {
        let platforms = platforms_of(system).ok_or(NoTarget::NotSynced)?;
        let played = platforms
            .iter()
            .find(|platform| self.played.get(platform).is_some());
        let platform = match played {
            Some(platform) => *platform,
            None if self.copy_without_core => platforms[0],
            None => return Err(NoTarget::NoCore(platforms[0])),
        };
        Ok(self.target_for(platform))
    }

    /// The Pocket platforms the plugin syncs games to that the Pocket's cores play, in the order
    /// of `EXTENSIONS`.
    pub fn played(&self) -> Vec<Target> {
        EXTENSIONS
            .iter()
            .filter(|(platform, _)| self.played.get(platform).is_some())
            .map(|(platform, _)| self.target_for(platform))
            .collect()
    }

    /// Pocket platform `platform`, with the extensions its cores list, or its usual ones when they
    /// list none or no core plays it.
    fn target_for(&self, platform: &'static str) -> Target {
        let listed = self
            .played
            .get(platform)
            .filter(|listed| !listed.is_empty());
        let extensions = match listed {
            Some(listed) => listed.to_vec(),
            None => usual_extensions(platform),
        };
        Target {
            platform,
            extensions,
        }
    }
}

/// The RomM systems whose games can go to Pocket platform `platform`, in the order of `SYSTEMS`:
/// `neo-geo-pocket` and `neo-geo-pocket-color` for `jtngpc`.
pub fn systems_for(platform: &str) -> Vec<&'static str> {
    SYSTEMS
        .iter()
        .filter(|(_, platforms)| platforms.contains(&platform))
        .map(|(system, _)| *system)
        .collect()
}

/// The extensions of Pocket platform `platform`'s games in `EXTENSIONS`.
fn usual_extensions(platform: &str) -> Vec<String> {
    EXTENSIONS
        .iter()
        .find(|(known, _)| *known == platform)
        .map(|(_, extensions)| extensions.iter().map(|extension| extension.to_string()))
        .into_iter()
        .flatten()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// A core playing `platform`, with a game slot taking `extensions`.
    fn core(platform: &str, extensions: &[&str]) -> Core {
        let mut listed = Extensions::default();
        listed.add(
            platform,
            extensions.iter().map(|extension| extension.to_string()),
        );
        Core {
            platforms: vec![platform.into()],
            extensions: listed,
            bios_files: Vec::new(),
        }
    }

    fn target(platform: &'static str, extensions: &[&str]) -> Target {
        let extensions = extensions.iter().map(|extension| extension.to_string());
        Target {
            platform,
            extensions: extensions.collect(),
        }
    }

    #[test]
    fn a_core_may_have_played_games_of_its_platforms_systems() {
        let may = |platforms: &[&str], system| {
            let platforms: Vec<String> = platforms.iter().map(|&name| name.into()).collect();
            may_play(Some(&platforms), system)
        };
        assert!(may(&["nes"], "nes") && may(&["nes"], "fds"));
        assert!(may(&["gbc"], "gbc") && may(&["gbc"], "gb"));
        assert!(may(&["sms"], "sg1000") && !may(&["sg1000"], "sms"));
        assert!(!may(&["2600"], "genesis") && !may(&["2600"], "atari7800"));
        assert!(may_play(None, "gba") && !may_play(None, "arcade"));
    }

    #[test]
    fn each_system_is_listed_once_and_each_platform_has_extensions() {
        let mut systems = HashSet::new();
        for (system, platforms) in SYSTEMS {
            assert!(systems.insert(system), "{system} is listed twice");
            assert!(!platforms.is_empty(), "{system}");
            for platform in *platforms {
                assert!(!usual_extensions(platform).is_empty(), "{platform}");
            }
        }
        let mut platforms = HashSet::new();
        for (platform, extensions) in EXTENSIONS {
            assert!(platforms.insert(platform), "{platform} is listed twice");
            assert!(
                SYSTEMS.iter().any(|(_, used)| used.contains(platform)),
                "{platform} isn't used"
            );
            for extension in *extensions {
                let lowercase = extension.to_lowercase() == *extension;
                assert!(lowercase && !extension.contains('.'), "{extension}");
            }
        }
    }

    #[test]
    fn a_game_goes_to_its_platform_with_the_extensions_its_cores_take() {
        let cores = [core("gba", &["gba"]), core("gba", &["gba", "rom"])];
        let platforms = Platforms::new(&cores, false);
        assert_eq!(platforms.target("gba"), Ok(target("gba", &["gba", "rom"])));
    }

    #[test]
    fn a_game_boy_game_goes_to_game_boy_even_with_only_a_color_core() {
        let platforms = Platforms::new(&[core("gbc", &["gb", "gbc"])], false);
        assert_eq!(platforms.target("gb"), Err(NoTarget::NoCore("gb")));
        assert_eq!(platforms.target("gbc"), Ok(target("gbc", &["gb", "gbc"])));
    }

    #[test]
    fn a_core_that_lists_no_extensions_gets_its_platforms_usual_ones() {
        let platforms = Platforms::new(&[core("coleco", &[])], false);
        assert_eq!(
            platforms.target("colecovision"),
            Ok(target("coleco", &["col", "rom", "bin"]))
        );
    }

    #[test]
    fn a_system_with_several_platforms_goes_to_the_first_with_a_core() {
        let platforms = Platforms::new(&[core("jtngpc", &["ngp", "ngc"])], false);
        let color_core = Ok(target("jtngpc", &["ngp", "ngc"]));
        assert_eq!(platforms.target("neo-geo-pocket-color"), color_core);
        assert_eq!(platforms.target("neo-geo-pocket"), color_core);
        let platforms = Platforms::new(&[core("jtngp", &["ngp"]), core("ngpc", &["ngp"])], false);
        assert_eq!(
            platforms.target("neo-geo-pocket"),
            Ok(target("ngpc", &["ngp"]))
        );
        assert_eq!(
            Platforms::new(&[core("jtngp", &["ngp"])], false).target("neo-geo-pocket-color"),
            Err(NoTarget::NoCore("ngpc"))
        );
    }

    #[test]
    fn games_without_a_core_are_skipped_unless_copied_too() {
        assert_eq!(
            Platforms::new(&[], false).target("snes"),
            Err(NoTarget::NoCore("snes"))
        );
        assert_eq!(
            Platforms::new(&[], true).target("snes"),
            Ok(target("snes", &["sfc", "smc", "bs"]))
        );
        assert_eq!(
            Platforms::new(&[], true).target("neo-geo-pocket"),
            Ok(target("ngpc", &["ngp", "ngc"]))
        );
    }

    #[test]
    fn a_system_the_plugin_doesnt_sync_has_no_target() {
        let platforms = Platforms::new(&[core("ng", &["prom"])], true);
        assert_eq!(platforms.target("neogeoaes"), Err(NoTarget::NotSynced));
    }

    #[test]
    fn the_played_platforms_are_those_the_plugin_syncs_with_a_core() {
        let cores = [
            core("gba", &["gba"]),
            core("coleco", &[]),
            core("gb", &["gb"]),
            core("ng", &["prom"]),
        ];
        assert_eq!(
            Platforms::new(&cores, true).played(),
            [
                target("gb", &["gb"]),
                target("gba", &["gba"]),
                target("coleco", &["col", "rom", "bin"]),
            ]
        );
    }

    #[test]
    fn a_platform_takes_the_games_of_each_system_that_maps_to_it() {
        assert_eq!(
            systems_for("jtngpc"),
            ["neo-geo-pocket", "neo-geo-pocket-color"]
        );
        assert_eq!(systems_for("jtngp"), ["neo-geo-pocket"]);
        assert_eq!(systems_for("pce"), ["tg16", "supergrafx"]);
        assert_eq!(systems_for("jtpatreon"), [] as [&str; 0]);
    }

    #[test]
    fn a_target_shows_its_platform_and_extensions() {
        let shown = target("gba", &["gba", "rom"]).to_string();
        assert_eq!(shown, "gba (.gba, .rom)");
    }
}
