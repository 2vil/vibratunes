//! Countries the content-country picker offers, in the same list as the Android app's
//! SUPPORTED_LOCATION (`core/common Config.kt`) and the classic app's `ui/src/lib/countries.ts`:
//! YouTube Music's catalogue is served per region, and the picker decides which one (`gl`)
//! requests carry.
//!
//! Each entry is `(code, English name, French name)`. Other interface languages fall back to the
//! English name, as the catalogs' other untranslated strings do.

pub(super) const COUNTRIES: [(&str, &str, &str); 109] = [
    ("AE", "United Arab Emirates", "Émirats arabes unis"),
    ("AR", "Argentina", "Argentine"),
    ("AT", "Austria", "Autriche"),
    ("AU", "Australia", "Australie"),
    ("AZ", "Azerbaijan", "Azerbaïdjan"),
    ("BA", "Bosnia & Herzegovina", "Bosnie-Herzégovine"),
    ("BD", "Bangladesh", "Bangladesh"),
    ("BE", "Belgium", "Belgique"),
    ("BG", "Bulgaria", "Bulgarie"),
    ("BH", "Bahrain", "Bahreïn"),
    ("BO", "Bolivia", "Bolivie"),
    ("BR", "Brazil", "Brésil"),
    ("BY", "Belarus", "Biélorussie"),
    ("CA", "Canada", "Canada"),
    ("CH", "Switzerland", "Suisse"),
    ("CL", "Chile", "Chili"),
    ("CO", "Colombia", "Colombie"),
    ("CR", "Costa Rica", "Costa Rica"),
    ("CY", "Cyprus", "Chypre"),
    ("CZ", "Czechia", "Tchéquie"),
    ("DE", "Germany", "Allemagne"),
    ("DK", "Denmark", "Danemark"),
    ("DO", "Dominican Republic", "République dominicaine"),
    ("DZ", "Algeria", "Algérie"),
    ("EC", "Ecuador", "Équateur"),
    ("EE", "Estonia", "Estonie"),
    ("EG", "Egypt", "Égypte"),
    ("ES", "Spain", "Espagne"),
    ("FI", "Finland", "Finlande"),
    ("FR", "France", "France"),
    ("GB", "United Kingdom", "Royaume-Uni"),
    ("GE", "Georgia", "Géorgie"),
    ("GH", "Ghana", "Ghana"),
    ("GR", "Greece", "Grèce"),
    ("GT", "Guatemala", "Guatemala"),
    ("HK", "Hong Kong SAR China", "R.A.S. chinoise de Hong Kong"),
    ("HN", "Honduras", "Honduras"),
    ("HR", "Croatia", "Croatie"),
    ("HU", "Hungary", "Hongrie"),
    ("ID", "Indonesia", "Indonésie"),
    ("IE", "Ireland", "Irlande"),
    ("IL", "Israel", "Israël"),
    ("IN", "India", "Inde"),
    ("IQ", "Iraq", "Irak"),
    ("IS", "Iceland", "Islande"),
    ("IT", "Italy", "Italie"),
    ("JM", "Jamaica", "Jamaïque"),
    ("JO", "Jordan", "Jordanie"),
    ("JP", "Japan", "Japon"),
    ("KE", "Kenya", "Kenya"),
    ("KH", "Cambodia", "Cambodge"),
    ("KR", "South Korea", "Corée du Sud"),
    ("KW", "Kuwait", "Koweït"),
    ("KZ", "Kazakhstan", "Kazakhstan"),
    ("LA", "Laos", "Laos"),
    ("LB", "Lebanon", "Liban"),
    ("LI", "Liechtenstein", "Liechtenstein"),
    ("LK", "Sri Lanka", "Sri Lanka"),
    ("LT", "Lithuania", "Lituanie"),
    ("LU", "Luxembourg", "Luxembourg"),
    ("LV", "Latvia", "Lettonie"),
    ("LY", "Libya", "Libye"),
    ("MA", "Morocco", "Maroc"),
    ("ME", "Montenegro", "Monténégro"),
    ("MK", "North Macedonia", "Macédoine du Nord"),
    ("MT", "Malta", "Malte"),
    ("MX", "Mexico", "Mexique"),
    ("MY", "Malaysia", "Malaisie"),
    ("NG", "Nigeria", "Nigeria"),
    ("NI", "Nicaragua", "Nicaragua"),
    ("NL", "Netherlands", "Pays-Bas"),
    ("NO", "Norway", "Norvège"),
    ("NP", "Nepal", "Népal"),
    ("NZ", "New Zealand", "Nouvelle-Zélande"),
    ("OM", "Oman", "Oman"),
    ("PA", "Panama", "Panama"),
    ("PE", "Peru", "Pérou"),
    ("PG", "Papua New Guinea", "Papouasie-Nouvelle-Guinée"),
    ("PH", "Philippines", "Philippines"),
    ("PK", "Pakistan", "Pakistan"),
    ("PL", "Poland", "Pologne"),
    ("PR", "Puerto Rico", "Porto Rico"),
    ("PT", "Portugal", "Portugal"),
    ("PY", "Paraguay", "Paraguay"),
    ("QA", "Qatar", "Qatar"),
    ("RO", "Romania", "Roumanie"),
    ("RS", "Serbia", "Serbie"),
    ("RU", "Russia", "Russie"),
    ("SA", "Saudi Arabia", "Arabie saoudite"),
    ("SE", "Sweden", "Suède"),
    ("SG", "Singapore", "Singapour"),
    ("SI", "Slovenia", "Slovénie"),
    ("SK", "Slovakia", "Slovaquie"),
    ("SN", "Senegal", "Sénégal"),
    ("SV", "El Salvador", "Salvador"),
    ("TH", "Thailand", "Thaïlande"),
    ("TN", "Tunisia", "Tunisie"),
    ("TR", "Türkiye", "Turquie"),
    ("TW", "Taiwan", "Taïwan"),
    ("TZ", "Tanzania", "Tanzanie"),
    ("UA", "Ukraine", "Ukraine"),
    ("UG", "Uganda", "Ouganda"),
    ("US", "United States", "États-Unis"),
    ("UY", "Uruguay", "Uruguay"),
    ("VE", "Venezuela", "Venezuela"),
    ("VN", "Vietnam", "Viêt Nam"),
    ("YE", "Yemen", "Yémen"),
    ("ZA", "South Africa", "Afrique du Sud"),
    ("ZW", "Zimbabwe", "Zimbabwe"),
];

fn is_french(locale: &str) -> bool {
    locale.split(['-', '_']).next().is_some_and(|l| l.eq_ignore_ascii_case("fr"))
}

/// `"France (FR)"`, the localized name followed by the code, as the picker and its trigger show
/// it. A code outside the list is shown as is.
pub(super) fn label(code: &str, locale: &str) -> String {
    match COUNTRIES.iter().find(|(c, ..)| *c == code) {
        Some((_, en, fr)) => {
            let name = if is_french(locale) { fr } else { en };
            format!("{name} ({code})")
        }
        None => code.to_owned(),
    }
}

/// Lower-cased words a search query can match: the code and the names in both languages offered,
/// so "états" and "united" both find the United States.
pub(super) fn search_text(code: &str) -> String {
    match COUNTRIES.iter().find(|(c, ..)| *c == code) {
        Some((code, en, fr)) => format!("{code} {en} {fr}").to_lowercase(),
        None => code.to_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picker_offers_every_android_country_once() {
        assert_eq!(COUNTRIES.len(), 109);
        let mut codes: Vec<&str> = COUNTRIES.iter().map(|(code, ..)| *code).collect();
        codes.sort_unstable();
        let unique = codes.len();
        codes.dedup();
        assert_eq!(codes.len(), unique, "a country is listed twice");
        for (code, en, fr) in COUNTRIES {
            assert_eq!(code.len(), 2, "{code}");
            assert!(code.bytes().all(|b| b.is_ascii_uppercase()), "{code}");
            assert!(!en.is_empty() && !fr.is_empty(), "{code} lacks a name");
        }
    }

    #[test]
    fn labels_are_localized_and_end_with_the_code() {
        assert_eq!(label("FR", "fr"), "France (FR)");
        assert_eq!(label("FR", "en"), "France (FR)");
        assert_eq!(label("US", "fr"), "États-Unis (US)");
        assert_eq!(label("US", "en"), "United States (US)");
        assert_eq!(label("FR", "de"), "France (FR)", "other languages fall back to English");
        assert_eq!(label("FR", "fr-CA"), "France (FR)");
        assert_eq!(label("ZZ", "en"), "ZZ");
    }

    #[test]
    fn search_text_covers_names_and_code() {
        let us = search_text("US");
        assert!(us.contains("états-unis"));
        assert!(us.contains("united states"));
        assert!(us.starts_with("us "));
    }
}
