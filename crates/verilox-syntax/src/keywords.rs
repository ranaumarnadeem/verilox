// SPDX-License-Identifier: Apache-2.0
/// Keyword set, selected by `` `begin_keywords``.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum KeywordVersion {
    /// IEEE 1364-1995.
    V1364_1995,
    /// IEEE 1364-2001.
    V1364_2001,
    /// IEEE 1364-2001 without the configuration keywords.
    V1364_2001Noconfig,
    /// IEEE 1364-2005.
    V1364_2005,
    /// IEEE 1800-2005.
    V1800_2005,
    /// IEEE 1800-2009.
    V1800_2009,
    /// IEEE 1800-2012.
    V1800_2012,
    /// IEEE 1800-2017.
    V1800_2017,
    /// IEEE 1800-2023.
    #[default]
    V1800_2023,
}

impl KeywordVersion {
    /// The version named by a `` `begin_keywords`` string such as `1364-2005`.
    pub fn from_spec(spec: &str) -> Option<KeywordVersion> {
        Some(match spec {
            "1364-1995" => KeywordVersion::V1364_1995,
            "1364-2001" => KeywordVersion::V1364_2001,
            "1364-2001-noconfig" => KeywordVersion::V1364_2001Noconfig,
            "1364-2005" => KeywordVersion::V1364_2005,
            "1800-2005" => KeywordVersion::V1800_2005,
            "1800-2009" => KeywordVersion::V1800_2009,
            "1800-2012" => KeywordVersion::V1800_2012,
            "1800-2017" => KeywordVersion::V1800_2017,
            "1800-2023" => KeywordVersion::V1800_2023,
            _ => return None,
        })
    }

    /// The `` `begin_keywords`` string for this version.
    pub fn spec(self) -> &'static str {
        match self {
            KeywordVersion::V1364_1995 => "1364-1995",
            KeywordVersion::V1364_2001 => "1364-2001",
            KeywordVersion::V1364_2001Noconfig => "1364-2001-noconfig",
            KeywordVersion::V1364_2005 => "1364-2005",
            KeywordVersion::V1800_2005 => "1800-2005",
            KeywordVersion::V1800_2009 => "1800-2009",
            KeywordVersion::V1800_2012 => "1800-2012",
            KeywordVersion::V1800_2017 => "1800-2017",
            KeywordVersion::V1800_2023 => "1800-2023",
        }
    }

    pub(crate) fn includes(self, set: KwSet) -> bool {
        use KwSet::*;
        match self {
            KeywordVersion::V1364_1995 => matches!(set, V1995),
            KeywordVersion::V1364_2001 => matches!(set, V1995 | V2001 | V2001Config),
            KeywordVersion::V1364_2001Noconfig => matches!(set, V1995 | V2001),
            KeywordVersion::V1364_2005 => matches!(set, V1995 | V2001 | V2001Config | V2005),
            KeywordVersion::V1800_2005 => !matches!(set, Sv2009 | Sv2012),
            KeywordVersion::V1800_2009 => !matches!(set, Sv2012),
            KeywordVersion::V1800_2012
            | KeywordVersion::V1800_2017
            | KeywordVersion::V1800_2023 => true,
        }
    }
}

/// The standard that introduced a keyword.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KwSet {
    V1995,
    V2001,
    /// Configuration keywords, absent from `1364-2001-noconfig`.
    V2001Config,
    V2005,
    Sv2005,
    Sv2009,
    Sv2012,
}
