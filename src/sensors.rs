// WMF Control (Windows Mac Fan Control) - MIT License
//! Human readable names for well known SMC sensor keys.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Temperature,
    Power,
    Voltage,
    Current,
}

impl Kind {
    pub fn from_key(k: &str) -> Option<Kind> {
        match k.as_bytes().first()? {
            b'T' => Some(Kind::Temperature),
            b'P' => Some(Kind::Power),
            b'V' => Some(Kind::Voltage),
            b'I' => Some(Kind::Current),
            _ => None,
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            Kind::Temperature => "°C",
            Kind::Power => "W",
            Kind::Voltage => "V",
            Kind::Current => "A",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Kind::Temperature => crate::i18n::tr("Temperatures", "Teploty"),
            Kind::Power => crate::i18n::tr("Power", "Príkon"),
            Kind::Voltage => crate::i18n::tr("Voltage", "Napätie"),
            Kind::Current => crate::i18n::tr("Current", "Prúd"),
        }
    }

    /// Plausible value range – everything outside is treated as "not a real sensor".
    pub fn plausible(self, v: f64) -> bool {
        match self {
            Kind::Temperature => (5.0..=130.0).contains(&v),
            Kind::Power => (0.0..=300.0).contains(&v) && v != 0.0,
            Kind::Voltage => (0.05..=30.0).contains(&v),
            Kind::Current => (0.0..=30.0).contains(&v) && v != 0.0,
        }
    }
}

pub fn name(key: &str) -> Option<String> {
    use crate::i18n::tr;
    let fixed = match key {
        "TC0P" => tr("CPU Proximity", "CPU – okolie"),
        "TC0D" | "TC0E" | "TC0F" => tr("CPU Die", "CPU čip"),
        "TC0H" => tr("CPU Heatsink", "CPU chladič"),
        "TCXC" | "TCXc" => tr("CPU PECI", "CPU PECI"),
        "TCSA" => tr("CPU System Agent", "CPU System Agent"),
        "TCGC" => tr("CPU Integrated Graphics", "CPU integrovaná grafika"),
        "TCTD" => tr("CPU Die (Package)", "CPU čip (puzdro)"),
        "TG0P" => tr("GPU Proximity", "GPU – okolie"),
        "TG0D" | "TGDD" => tr("GPU Die", "GPU čip"),
        "TG0H" => tr("GPU Heatsink", "GPU chladič"),
        "TGVP" => tr("GPU VRAM Proximity", "GPU VRAM – okolie"),
        "TB0T" => tr("Battery TS_MAX", "Batéria TS_MAX"),
        "TB1T" => tr("Battery 1", "Batéria 1"),
        "TB2T" => tr("Battery 2", "Batéria 2"),
        "TB3T" => tr("Battery 3", "Batéria 3"),
        "TH0x" | "TH0X" | "TH0a" | "TH0b" | "TH0A" | "TH0B" => tr("SSD", "SSD"),
        "Th0H" | "Th1H" | "Th2H" => tr("Heatsink", "Chladič"),
        "TM0P" => tr("Memory Proximity", "Pamäť – okolie"),
        "TM0S" => tr("Memory Slot", "Pamäťový slot"),
        "Tm0P" => tr("Mainboard Proximity", "Základná doska – okolie"),
        "TPCD" => tr("PCH Die", "PCH čip"),
        "TP0P" | "TPCP" => tr("PCH Proximity", "PCH – okolie"),
        "Ts0P" => tr("Palm Rest Left", "Opierka dlaní vľavo"),
        "Ts1P" => tr("Palm Rest Right", "Opierka dlaní vpravo"),
        "Ts0S" => tr("Trackpad", "Trackpad"),
        "TA0P" | "TA0V" | "TA0p" => tr("Ambient", "Okolie"),
        "TaLC" => tr("Airflow Left", "Prúdenie vzduchu vľavo"),
        "TaRC" => tr("Airflow Right", "Prúdenie vzduchu vpravo"),
        "TW0P" => tr("Wi-Fi Module", "Wi-Fi modul"),
        "TI0P" | "TI1P" => tr("Thunderbolt Proximity", "Thunderbolt – okolie"),
        "TT0D" | "TT1D" => tr("Thunderbolt Die", "Thunderbolt čip"),
        "TL0P" => tr("LCD Proximity", "LCD – okolie"),
        "TN0P" | "TN0D" => tr("Northbridge", "Northbridge"),
        "TS0V" => tr("Skin", "Povrch"),
        "PSTR" => tr("System Total", "Celý systém"),
        "PCPC" | "PC0C" => tr("CPU Cores", "CPU jadrá"),
        "PCPG" | "PCGC" => tr("CPU Graphics", "CPU grafika"),
        "PCPT" | "PC0R" => tr("CPU Package", "CPU puzdro"),
        "PCTR" => tr("CPU Total", "CPU spolu"),
        "PG0R" | "PGTR" => tr("GPU", "GPU"),
        "PDTR" => tr("DC In", "Napájací vstup"),
        "PPBR" => tr("Battery", "Batéria"),
        "PZ0E" | "PZ1E" => tr("Charger", "Nabíjačka"),
        "VD0R" => tr("DC In Voltage", "Napätie vstupu"),
        "VP0R" => tr("Power Rail", "Napájacia vetva"),
        "VBAT" => tr("Battery Voltage", "Napätie batérie"),
        "VC0C" => tr("CPU Core Voltage", "Napätie jadier CPU"),
        "VG0C" => tr("GPU Core Voltage", "Napätie jadra GPU"),
        "ID0R" => tr("DC In Current", "Prúd vstupu"),
        "IBAC" => tr("Battery Current", "Prúd batérie"),
        "IC0C" => tr("CPU Core Current", "Prúd jadier CPU"),
        "IG0C" => tr("GPU Core Current", "Prúd jadra GPU"),
        "IPBR" => tr("Battery Rail Current", "Prúd vetvy batérie"),
        _ => "",
    };
    if !fixed.is_empty() {
        return Some(fixed.to_string());
    }
    let b = key.as_bytes();
    // TCnC = CPU core n
    if b.len() == 4 && b[0] == b'T' && b[1] == b'C' && b[3] == b'C' && b[2].is_ascii_digit() {
        return Some(format!("{} {}", tr("CPU Core", "CPU jadro"), b[2] - b'0'));
    }
    if b.len() == 4 && b[0] == b'T' && b[1] == b'C' && b[3] == b'c' && b[2].is_ascii_digit() {
        return Some(format!("{} {} {}", tr("CPU Core", "CPU jadro"), b[2] - b'0', tr("(alt)", "(alt.)")));
    }
    None
}
