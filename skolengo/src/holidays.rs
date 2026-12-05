// SPDX-License-Identifier: GPL-3.0-or-later

//! A French school's holidays, from the Ministry of Education's open data:
//! the dataset « Le calendrier scolaire » (`fr-en-calendrier-scolaire`, on
//! data.education.gouv.fr, Licence Ouverte v2.0), read through its public
//! records API, keyless. Skolengo itself gives no holidays: neither community
//! client knows an endpoint for them.
//!
//! - **Which holidays**: those of the school's académie, from its postcode
//!   (Skolengo's school carries `zipCode`, TS `models/School/School.ts`): the
//!   département, then the académie, which the dataset names in `location`
//!   with its zone. A school outside France, or without a postcode, has none.
//! - **Their days**: the dataset gives each holiday's departure and the day
//!   classes resume, as Paris midnights in UTC (read 5 December 2026: the
//!   2026-2027 Toussaint of Toulouse, `2026-10-16T22:00:00+00:00` to
//!   `2026-11-01T23:00:00+00:00`, is the published « samedi 17 octobre » to
//!   « lundi 2 novembre »). The departure day is still a class day (the
//!   holidays begin after class, as Sioul's own subscriptions to the
//!   Ministry's files read them), so the free days run from the day after the
//!   departure to the day before classes resume. A record whose two dates
//!   are the same day (a bridge, « Pont de l'Ascension ») is that one day.
//! - **Whose**: the pupils' records (`population` « Élèves » or « - »); the
//!   teachers' alone (« Enseignants ») are left out.

use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde_json::Value;
use sioul_extension::{Request, url};

/// The dataset's records (Opendatasoft's Explore API v2.1).
pub const RECORDS: &str = "https://data.education.gouv.fr/api/explore/v2.1/catalog/datasets/fr-en-calendrier-scolaire/records";
/// The most records a year of one académie may hold, asked in one request
/// (2026-2027: 7 for Toulouse, the most any académie had was under 15).
const MOST_RECORDS: &str = "100";

/// One holiday: its first free day, the day classes resume, and its name as
/// the Ministry writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holiday {
    pub first: Date,
    pub resume: Date,
    pub name: String,
}

/// The académie of a school's postcode, as the dataset names it (`location`);
/// none outside France, for a postcode that is not one, or for a territory
/// the dataset does not cover (New Caledonia, Wallis and Futuna).
pub fn academy(zip: &str, country: Option<&str>) -> Option<&'static str> {
    if let Some(country) = country.map(str::trim).filter(|c| !c.is_empty()) {
        let country = country.to_lowercase();
        if !matches!(country.as_str(), "france" | "fr" | "fra") {
            return None;
        }
    }
    let zip = zip.trim();
    if zip.len() != 5 || !zip.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let overseas = match &zip[..3] {
        "971" | "977" | "978" => Some("Guadeloupe"),
        "972" => Some("Martinique"),
        "973" => Some("Guyane"),
        "974" => Some("Réunion"),
        "975" => Some("Saint Pierre et Miquelon"),
        "976" => Some("Mayotte"),
        "987" => Some("Polynésie"),
        _ => None,
    };
    if overseas.is_some() || zip.starts_with("97") || zip.starts_with("98") {
        return overseas;
    }
    let academy = match &zip[..2] {
        "04" | "05" | "13" | "84" => "Aix-Marseille",
        "02" | "60" | "80" => "Amiens",
        "25" | "39" | "70" | "90" => "Besançon",
        "24" | "33" | "40" | "47" | "64" => "Bordeaux",
        "03" | "15" | "43" | "63" => "Clermont-Ferrand",
        "20" => "Corse",
        "77" | "93" | "94" => "Créteil",
        "21" | "58" | "71" | "89" => "Dijon",
        "07" | "26" | "38" | "73" | "74" => "Grenoble",
        "59" | "62" => "Lille",
        "19" | "23" | "87" => "Limoges",
        "01" | "42" | "69" => "Lyon",
        "11" | "30" | "34" | "48" | "66" => "Montpellier",
        "54" | "55" | "57" | "88" => "Nancy-Metz",
        "44" | "49" | "53" | "72" | "85" => "Nantes",
        "06" | "83" => "Nice",
        "14" | "27" | "50" | "61" | "76" => "Normandie",
        "18" | "28" | "36" | "37" | "41" | "45" => "Orléans-Tours",
        "75" => "Paris",
        "16" | "17" | "79" | "86" => "Poitiers",
        "08" | "10" | "51" | "52" => "Reims",
        "22" | "29" | "35" | "56" => "Rennes",
        "67" | "68" => "Strasbourg",
        "09" | "12" | "31" | "32" | "46" | "65" | "81" | "82" => "Toulouse",
        "78" | "91" | "92" | "95" => "Versailles",
        _ => return None,
    };
    Some(academy)
}

/// The school year of `today`, by the year it begins: from August on, the one
/// beginning that year; before, the one that began the year before.
pub fn school_year(today: Date) -> i16 {
    if today.month() >= 8 { today.year() } else { today.year() - 1 }
}

/// The dataset's name of the school year beginning in `year` (`2026-2027`).
pub fn year_label(year: i16) -> String {
    format!("{year}-{}", year + 1)
}

/// The request of one académie's holidays for one school year.
pub fn request(location: &str, year: i16, agent: &str) -> Request {
    let filter = format!("location=\"{location}\" and annee_scolaire=\"{}\"", year_label(year));
    let address = format!(
        "{RECORDS}?{}",
        url::form(&[("select", "description,population,start_date,end_date"), ("where", &filter), ("order_by", "start_date"), ("limit", MOST_RECORDS)])
    );
    Request::get(address).header("Accept", "application/json").header("User-Agent", agent)
}

/// A date of the dataset, as Paris's civil date.
fn day(text: &str) -> Option<Date> {
    let at: jiff::Timestamp = text.parse().ok()?;
    let paris = jiff::tz::db().get("Europe/Paris").unwrap_or(TimeZone::UTC);
    Some(at.to_zoned(paris).date())
}

/// The holidays of an answer, each once, the earliest first; the teachers'
/// records left out. An answer that does not read: why.
pub fn read(body: &str) -> Result<Vec<Holiday>, String> {
    let answer: Value = serde_json::from_str(body).map_err(|_| "the answer is not JSON".to_string())?;
    let records = answer["results"].as_array().ok_or_else(|| "the answer holds no results".to_string())?;
    let mut holidays: Vec<Holiday> = Vec::new();
    for record in records {
        let population = record["population"].as_str().unwrap_or("-").trim();
        if population.eq_ignore_ascii_case("Enseignants") {
            continue;
        }
        let (Some(departure), Some(resume)) = (record["start_date"].as_str().and_then(day), record["end_date"].as_str().and_then(day)) else {
            continue;
        };
        let name = record["description"].as_str().map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Vacances scolaires").to_string();
        let first = departure.tomorrow().unwrap_or(departure);
        // A bridge (the same day twice), or a departure the eve of the return: that one day.
        let (first, resume) = if first >= resume { (departure, departure.tomorrow().unwrap_or(departure)) } else { (first, resume) };
        let holiday = Holiday { first, resume, name };
        if !holidays.contains(&holiday) {
            holidays.push(holiday);
        }
    }
    holidays.sort_by(|a, b| (a.first, a.resume, &a.name).cmp(&(b.first, b.resume, &b.name)));
    Ok(holidays)
}

/// The last class day of the year: the departure of the holiday that begins
/// in June or July, the latest of them (the summer's, or the austral
/// winter's overseas); none when the year holds none.
pub fn last_class_day(holidays: &[Holiday]) -> Option<Date> {
    holidays.iter().filter(|h| matches!(h.first.month(), 6 | 7)).map(|h| h.first).max().and_then(|first| first.yesterday().ok())
}

/// A holiday's name in English, for the Ministry's usual ones; any other kept in French.
pub fn english(name: &str) -> &str {
    let plain = name.trim().replace('\u{2019}', "'").to_lowercase();
    match plain.as_str() {
        "vacances de la toussaint" => "All Saints' holidays",
        "vacances de noël" => "Christmas holidays",
        "vacances d'hiver" => "Winter holidays",
        "vacances de printemps" => "Spring holidays",
        "vacances d'été" => "Summer holidays",
        "pont de l'ascension" => "Ascension bridge",
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_postcode_gives_its_academie() {
        assert_eq!(academy("31000", Some("France")), Some("Toulouse"));
        assert_eq!(academy("75011", None), Some("Paris"));
        assert_eq!(academy("20090", Some("FR")), Some("Corse"), "2A");
        assert_eq!(academy("20200", None), Some("Corse"), "2B");
        assert_eq!(academy("97400", None), Some("Réunion"));
        assert_eq!(academy("97133", None), Some("Guadeloupe"), "Saint-Barthélemy");
        assert_eq!(academy("98800", None), None, "New Caledonia is not in the dataset");
        assert_eq!(academy("14000", None), Some("Normandie"));
        assert_eq!(academy("1000", Some("Belgique")), None);
        assert_eq!(academy("31000", Some("Belgique")), None, "a postcode of another country");
        assert_eq!(academy("", None), None);
        assert_eq!(academy("3100A", None), None);
    }

    #[test]
    fn the_school_year_turns_in_august() {
        let year = |y, m, d| school_year(Date::new(y, m, d).unwrap());
        assert_eq!((year(2026, 12, 5), year(2027, 7, 31), year(2027, 8, 1)), (2026, 2026, 2027));
        assert_eq!(year_label(2026), "2026-2027");
        let asked = request("Saint Pierre et Miquelon", 2026, "agent").url;
        assert_eq!(url::query_value(&asked, "where").as_deref(), Some("location=\"Saint Pierre et Miquelon\" and annee_scolaire=\"2026-2027\""));
    }

    #[test]
    fn holidays_begin_after_class() {
        let body = r#"{"results": [
            {"description": "Vacances de la Toussaint", "population": "-", "start_date": "2026-10-16T22:00:00+00:00", "end_date": "2026-11-01T23:00:00+00:00"},
            {"description": "Pont de l'Ascension", "population": "-", "start_date": "2027-05-06T22:00:00+00:00", "end_date": "2027-05-06T22:00:00+00:00"},
            {"description": "Vacances d'Été", "population": "Élèves", "start_date": "2027-07-02T22:00:00+00:00", "end_date": "2027-09-01T22:00:00+00:00"},
            {"description": "Vacances d'Été", "population": "Enseignants", "start_date": "2027-07-02T22:00:00+00:00", "end_date": "2027-08-31T22:00:00+00:00"},
            {"description": "Vacances de la Toussaint", "population": "-", "start_date": "2026-10-16T22:00:00+00:00", "end_date": "2026-11-01T23:00:00+00:00"}
        ]}"#;
        let holidays = read(body).unwrap();
        let d = |y, m, n| Date::new(y, m, n).unwrap();
        assert_eq!(holidays.len(), 3, "the teachers' summer and a record twice left out: {holidays:?}");
        assert_eq!((holidays[0].first, holidays[0].resume), (d(2026, 10, 18), d(2026, 11, 2)), "from the day after the departure");
        assert_eq!((holidays[1].first, holidays[1].resume), (d(2027, 5, 7), d(2027, 5, 8)), "a bridge is its one day");
        assert_eq!(holidays[2].first, d(2027, 7, 4));
        assert_eq!(last_class_day(&holidays), Some(d(2027, 7, 3)), "the departure is a class day");
        assert_eq!(english(&holidays[0].name), "All Saints' holidays");
        assert_eq!(english("Vacances après 1ère période"), "Vacances après 1ère période");
        assert!(read("{}").is_err() && read("not json").is_err());
        assert_eq!(read(r#"{"results": []}"#), Ok(Vec::new()));
    }
}
