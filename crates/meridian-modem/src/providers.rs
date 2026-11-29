//! The access points operators give out, from the database of
//! mobile-broadband-provider-info where it is installed.

use std::path::PathBuf;

const DATABASE: &str = "mobile-broadband-provider-info/serviceproviders.xml";

/// A way onto the internet an operator gives out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessPoint {
    /// The operator it is of.
    pub operator: String,
    /// What the operator calls it, when it has more than one.
    pub name: String,
    pub apn: String,
    pub username: String,
    pub password: String,
}

/// The access points for the internet in `database` of the operators whose
/// network has `code`, its country's three digits then its own; those of
/// the operator called `operator` first, as several can share a network.
pub fn access_points(database: &str, code: &str, operator: &str) -> Vec<AccessPoint> {
    let Some((country, network)) = code.split_at_checked(3) else {
        return Vec::new();
    };
    // The database names its DTD, which the parser turns down unless told.
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..roxmltree::ParsingOptions::default()
    };
    let document = match roxmltree::Document::parse_with_options(database, options) {
        Ok(document) => document,
        Err(error) => {
            tracing::warn!("the operators' database is not read: {error}");
            return Vec::new();
        }
    };
    let named = |node: roxmltree::Node, name: &str| {
        node.children()
            .find(|child| child.has_tag_name(name))
            .and_then(|child| child.text())
            .map(|text| text.trim().to_owned())
            .unwrap_or_default()
    };
    let mut points = Vec::new();
    for provider in document
        .descendants()
        .filter(|node| node.has_tag_name("provider"))
    {
        let name = named(provider, "name");
        for gsm in provider.children().filter(|node| node.has_tag_name("gsm")) {
            let here = gsm.children().any(|id| {
                id.has_tag_name("network-id")
                    && id.attribute("mcc") == Some(country)
                    && id.attribute("mnc") == Some(network)
            });
            if !here {
                continue;
            }
            let internet = |apn: &roxmltree::Node| {
                let mut usages = apn
                    .children()
                    .filter(|usage| usage.has_tag_name("usage"))
                    .filter_map(|usage| usage.attribute("type"))
                    .peekable();
                usages.peek().is_none() || usages.any(|usage| usage.contains("internet"))
            };
            points.extend(
                gsm.children()
                    .filter(|apn| apn.has_tag_name("apn") && internet(apn))
                    .filter_map(|apn| {
                        Some(AccessPoint {
                            operator: name.clone(),
                            name: named(apn, "name"),
                            apn: apn.attribute("value")?.to_owned(),
                            username: named(apn, "username"),
                            password: named(apn, "password"),
                        })
                    }),
            );
        }
    }
    let own = |point: &AccessPoint| point.operator.trim().eq_ignore_ascii_case(operator.trim());
    points.sort_by_key(|point| !own(point));
    points
}

fn installed() -> Option<PathBuf> {
    std::iter::once(meridian_dirs::data_home())
        .chain(meridian_dirs::data_dirs())
        .map(|directory| directory.join(DATABASE))
        .find(|database| database.is_file())
}

/// As [`access_points`], from the database installed; none without one. It
/// reads a file of some hundred kilobytes, which is for a thread of its own.
pub fn installed_access_points(code: &str, operator: &str) -> Vec<AccessPoint> {
    let Some(database) = installed() else {
        return Vec::new();
    };
    match std::fs::read_to_string(&database) {
        Ok(text) => access_points(&text, code, operator),
        Err(error) => {
            tracing::warn!("{} is not read: {error}", database.display());
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATABASE: &str = r#"<?xml version="1.0" encoding='utf-8'?>
<!DOCTYPE serviceproviders SYSTEM "serviceproviders.2.dtd">
<serviceproviders format="2.0">
<country code="de">
  <provider>
    <name>Home Mobile</name>
    <gsm>
      <network-id mcc="262" mnc="01"/>
      <network-id mcc="262" mnc="06"/>
      <apn value="internet.home">
        <plan type="postpaid"/>
        <usage type="internet"/>
        <name>Contract</name>
        <username>home</username>
        <password>hm</password>
      </apn>
      <apn value="mms.home"><usage type="mms"/></apn>
      <apn value="plain.home"/>
    </gsm>
  </provider>
  <provider>
    <name>Lodger</name>
    <gsm>
      <network-id mcc="262" mnc="01"/>
      <apn value="internet.lodger"><usage type="internet"/></apn>
    </gsm>
  </provider>
  <provider>
    <name>Elsewhere</name>
    <gsm>
      <network-id mcc="262" mnc="02"/>
      <apn value="internet.elsewhere"><usage type="internet"/></apn>
    </gsm>
    <cdma><name>Old</name></cdma>
  </provider>
</country>
</serviceproviders>"#;

    fn apns(code: &str, operator: &str) -> Vec<String> {
        access_points(DATABASE, code, operator)
            .into_iter()
            .map(|point| point.apn)
            .collect()
    }

    #[test]
    fn a_network_s_access_points_for_the_internet_are_found_by_its_code() {
        assert_eq!(
            apns("26201", ""),
            ["internet.home", "plain.home", "internet.lodger"]
        );
        assert_eq!(apns("26206", ""), ["internet.home", "plain.home"]);
        assert_eq!(apns("26202", ""), ["internet.elsewhere"]);
        assert!(apns("26203", "").is_empty());
        assert!(apns("26", "").is_empty());
        assert_eq!(
            access_points(DATABASE, "26201", "")[0],
            AccessPoint {
                operator: "Home Mobile".to_owned(),
                name: "Contract".to_owned(),
                apn: "internet.home".to_owned(),
                username: "home".to_owned(),
                password: "hm".to_owned(),
            }
        );
    }

    #[test]
    fn the_sim_s_own_operator_comes_before_those_sharing_its_network() {
        assert_eq!(
            apns("26201", "lodger "),
            ["internet.lodger", "internet.home", "plain.home"]
        );
    }

    #[test]
    fn a_database_that_is_not_xml_gives_none() {
        assert!(access_points("<serviceproviders", "26201", "").is_empty());
    }
}
