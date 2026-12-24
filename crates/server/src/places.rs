//! Places explicitly attached to a post. Never infer one from an actor, file or quote.
use plamenu_ap::activity::{NotePlace, one_or_many};
use plamenu_db::status_place::StatusPlace;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;

// ISO 3166-1 alpha-2. No addresses or search terms leave the server.
pub(crate) const COUNTRIES: &str = "AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ BR BS BT BV BW BY BZ CA CC CD CF CG CH CI CK CL CM CN CO CR CU CV CW CX CY CZ DE DJ DK DM DO DZ EC EE EG EH ER ES ET FI FJ FK FM FO FR GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY HK HM HN HR HT HU ID IE IL IM IN IO IQ IR IS IT JE JM JO JP KE KG KH KI KM KN KP KR KW KY KZ LA LB LC LI LK LR LS LT LU LV LY MA MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT MU MV MW MX MY MZ NA NC NE NF NG NI NL NO NP NR NU NZ OM PA PE PF PG PH PK PL PM PN PR PS PT PW PY QA RE RO RS RU RW SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST SV SX SY SZ TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ UA UG UM US UY UZ VA VC VE VG VI VN VU WF WS YE YT ZA ZM ZW";

/// The local authoring surface deliberately accepts no coordinates or external IDs.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaceInput {
    #[serde(default)]
    pub locality: Option<String>,
    pub country_code: String,
}

#[derive(Debug, Default)]
pub enum PlaceEdit {
    #[default]
    Keep,
    Remove,
    Set(PlaceInput),
}

impl<'de> Deserialize<'de> for PlaceEdit {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Option::<PlaceInput>::deserialize(d)?.map_or(Self::Remove, Self::Set))
    }
}

impl PlaceEdit {
    /// Preview and save must agree, including when an older client omitted the field.
    pub(crate) async fn resolve(
        self,
        pool: &plamenu_db::PgPool,
        stored: &plamenu_db::status::Status,
    ) -> Result<(Option<StatusPlace>, bool), ApiError> {
        let previous = plamenu_db::status_place::find(pool, stored.id).await?;
        Ok(match self {
            Self::Keep => (previous, false),
            Self::Remove => (None, previous.is_some()),
            Self::Set(input) => {
                input.validate(
                    &stored.visibility,
                    stored.in_reply_to_id.is_some(),
                    stored.object_type.as_deref() == Some("Event"),
                )?;
                let next = input.row(stored.id);
                let changed = previous.as_ref() != Some(&next);
                (Some(next), changed)
            }
        })
    }
}

impl PlaceInput {
    pub(crate) fn validate(
        &self,
        visibility: &str,
        reply: bool,
        event: bool,
    ) -> Result<(), ApiError> {
        if visibility != "public" || reply || event {
            return Err(ApiError::Unprocessable(
                "A location requires a public top-level post. Events use their own venue.".into(),
            ));
        }
        let country = self.country_code.trim();
        if !COUNTRIES
            .split_ascii_whitespace()
            .any(|code| code.eq_ignore_ascii_case(country))
        {
            return Err(ApiError::Unprocessable(
                "Choose a valid two-letter country code.".into(),
            ));
        }
        if let Some(town) = &self.locality
            && (town.trim().chars().count() > 128
                || town.contains(char::is_control)
                || town.contains(['<', '>']))
        {
            return Err(ApiError::Unprocessable(
                "Enter a town or city in plain text, up to 128 characters.".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn row(&self, status_id: i64) -> StatusPlace {
        let locality = self
            .locality
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        StatusPlace {
            status_id,
            name: locality.clone(),
            locality,
            country: Some(self.country_code.trim().to_ascii_uppercase()),
            ..Default::default()
        }
    }
}

pub(crate) fn wire(row: &StatusPlace) -> NotePlace<'_> {
    NotePlace {
        locality: row.locality.as_deref(),
        country: row.country.as_deref(),
    }
}

/// Keep coordinates, street addresses and remote identifiers out of client-facing data.
pub(crate) fn entity(row: &StatusPlace) -> Value {
    let code = row
        .country
        .as_deref()
        .filter(|country| country.len() == 2 && country.bytes().all(|b| b.is_ascii_alphabetic()))
        .map(str::to_ascii_uppercase);
    json!({"name":row.name, "locality":row.locality, "region":row.region,
           "country":row.country,"country_code":code})
}

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| {
            let s = value.as_str()?.trim();
            (s.len() <= 32)
                .then(|| s.replace(',', ".").parse().ok())
                .flatten()
        })
        .filter(|n| n.is_finite())
}

fn identity(value: &Value) -> Option<&str> {
    value
        .as_str()
        .or_else(|| value.get("id")?.as_str())
        .or_else(|| value.get("href")?.as_str())
        .filter(|s| {
            s.len() <= 2048
                && !s.contains(char::is_control)
                && plamenu_federation::is_federation_url(s)
        })
}

fn read_place(value: &Value, status_id: i64) -> Option<StatusPlace> {
    if let Some(types) = value.get("type")
        && !one_or_many(Some(types))
            .iter()
            .take(8)
            .any(|t| t == "Place")
    {
        return None;
    }
    let plain = |v: &Value| {
        let raw = v.as_str()?.trim();
        if raw.len() > 1024 || raw.contains('\0') {
            return None;
        }
        let text = plamenu_ap::text::sanitize_remote_plain(raw);
        let text = text.trim();
        (!text.is_empty() && !text.contains(char::is_control) && text.chars().count() <= 256)
            .then(|| text.to_owned())
    };
    let part = |key: &str| plain(&value["address"][key]).or_else(|| plain(&value[key]));
    let mut row = StatusPlace {
        status_id,
        name: plain(value).or_else(|| plain(&value["name"])).or_else(|| {
            value["nameMap"]
                .as_object()?
                .values()
                .take(8)
                .find_map(plain)
        }),
        locality: part("addressLocality"),
        region: part("addressRegion"),
        country: part("addressCountry").or_else(|| part("country")),
        street: part("streetAddress"),
        postal_code: part("postalCode"),
        place_uri: identity(&value["id"]).map(str::to_owned),
        aliases: one_or_many(value.get("alsoKnownAs"))
            .iter()
            .take(8)
            .filter_map(identity)
            .map(str::to_owned)
            .collect(),
        ..Default::default()
    };
    if let (Some(lat), Some(lon)) = (number(&value["latitude"]), number(&value["longitude"]))
        && lat.abs() <= 90.0
        && lon.abs() <= 180.0
    {
        row.latitude = Some(lat);
        row.longitude = Some(lon);
        let scale = match value.get("units").map(Value::as_str) {
            None | Some(Some("m")) => Some(1.0),
            Some(Some("km")) => Some(1000.0),
            Some(Some("mi")) => Some(1_609.344),
            Some(Some("ft")) => Some(0.3048),
            Some(Some("cm")) => Some(0.01),
            Some(Some("in")) => Some(0.0254),
            _ => None,
        };
        row.radius_m = number(&value["radius"])
            .zip(scale)
            .map(|(r, s)| r * s)
            .filter(|r| r.is_finite() && *r > 0.0);
    }
    (row.name.is_some()
        || row.locality.is_some()
        || row.country.is_some()
        || row.region.is_some()
        || row.latitude.is_some())
    .then_some(row)
}

pub(crate) fn incoming(object: &Value, status_id: i64) -> Option<StatusPlace> {
    one_or_many(object.get("location"))
        .iter()
        .take(16)
        .find_map(|v| read_place(v, status_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_precision_cannot_discard_a_valid_label_or_create_a_partial_point() {
        let row = incoming(
            &json!({"location":{"type":"Place","name":"<b>Here</b>",
            "latitude":200,"longitude":30,"radius":5,"units":"km",
            "id":"javascript:example","alsoKnownAs":["data:bogus"]}}),
            1,
        )
        .unwrap();
        assert_eq!(row.name.as_deref(), Some("Here"));
        assert_eq!(
            (row.latitude, row.longitude, row.radius_m),
            (None, None, None)
        );
        assert!(row.place_uri.is_none() && row.aliases.is_empty());
        assert!(incoming(&json!({"location":{"type":"Person","name":"Who"}}), 1).is_none());
        assert_eq!(
            incoming(&json!({"location":"Athens"}), 1)
                .unwrap()
                .name
                .as_deref(),
            Some("Athens")
        );
    }
}
