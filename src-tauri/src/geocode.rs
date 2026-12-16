use serde::Serialize;
use serde_json::Value;
use std::{io::Read, time::Duration};

#[derive(Serialize)]
pub struct Place {
    label: String,
    lat: f64,
    lon: f64,
}
fn place(feature: &Value) -> Option<Place> {
    let xy = feature["geometry"]["coordinates"].as_array()?;
    let lon = xy.first()?.as_f64()?;
    let lat = xy.get(1)?.as_f64()?;
    if lat.abs() > 90. || lon.abs() > 180. {
        return None;
    }
    let props = &feature["properties"];
    let address = ["housenumber", "street"]
        .iter()
        .filter_map(|key| props[*key].as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let mut parts = Vec::new();
    for part in [
        props["name"].as_str(),
        Some(address.as_str()),
        props["city"].as_str(),
        props["state"].as_str(),
        props["postcode"].as_str(),
        props["country"].as_str(),
    ]
    .into_iter()
    .flatten()
    {
        if !part.is_empty() && !parts.contains(&part) {
            parts.push(part);
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(Place {
        label: parts.join(", ").chars().take(500).collect(),
        lat,
        lon,
    })
}
#[tauri::command]
pub async fn geocode(
    query: Option<String>,
    lat: Option<f64>,
    lon: Option<f64>,
) -> Result<Vec<Place>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut url = reqwest::Url::parse("https://photon.komoot.io/api/").unwrap();
        match (query, lat, lon) {
            (Some(text), None, None) if !text.trim().is_empty() && text.len() <= 1000 => {
                url.query_pairs_mut()
                    .append_pair("q", text.trim())
                    .append_pair("limit", "8");
            }
            (None, Some(y), Some(x)) if y.abs() <= 90. && x.abs() <= 180. => {
                url.set_path("/reverse");
                url.query_pairs_mut()
                    .append_pair("lat", &y.to_string())
                    .append_pair("lon", &x.to_string())
                    .append_pair("limit", "1");
            }
            _ => return Err("Invalid location.".to_string()),
        }
        let response = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(6))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!(
                "Inkwell/",
                env!("CARGO_PKG_VERSION"),
                " (https://github.com/vcsoc/inkwell)"
            ))
            .build()
            .and_then(|client| client.get(url).send())
            .and_then(|r| r.error_for_status())
            .map_err(|_| "Address search unavailable.")?;
        let data: Value = serde_json::from_reader(response.take(512 * 1024))
            .map_err(|_| "Invalid address response.")?;
        Ok(data["features"]
            .as_array()
            .ok_or("No features.")?
            .iter()
            .take(8)
            .filter_map(place)
            .collect())
    })
    .await
    .map_err(|_| "Address worker stopped.".to_owned())?
}
#[cfg(test)]
mod tests {
    #[test]
    fn coordinates_and_address() {
        let sample = serde_json::json!({"geometry":{"coordinates":[-79.4,43.7]},"properties":{"housenumber":"20","street":"Bay St","city":"Toronto"}});
        let result = super::place(&sample).unwrap();
        assert_eq!(result.label, "20 Bay St, Toronto");
        assert_eq!(result.lat, 43.7);
        assert_eq!(result.lon, -79.4);
    }
}
