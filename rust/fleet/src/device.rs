//! The computers of an organisation as `/v1/devices` lists them.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A computer's id as the cloud issues it: `dev_…` or `src_…`. Only one that
/// parses is ever dialled.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Id(String);

impl Id {
    pub fn parse(text: &str) -> Option<Id> {
        let rest = text
            .strip_prefix("dev_")
            .or_else(|| text.strip_prefix("src_"))?;
        (!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
            .then(|| Id(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Id {
    type Error = &'static str;

    fn try_from(text: String) -> std::result::Result<Id, Self::Error> {
        Id::parse(&text).ok_or("not a computer's id")
    }
}

impl From<Id> for String {
    fn from(id: Id) -> String {
        id.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Device {
    pub id: Id,
    pub name: String,
    /// `online`, `offline` or `revoked`.
    pub state: String,
}

impl Device {
    fn online(&self) -> bool {
        self.state == "online"
    }
}

/// The rows of a list that name a computer.
pub(crate) fn rows(list: &Value) -> Vec<Device> {
    let field = |d: &Value, key: &str| d[key].as_str().unwrap_or_default().to_string();
    list["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            Some(Device {
                id: Id::parse(&field(d, "id"))?,
                name: field(d, "name"),
                state: field(d, "state"),
            })
        })
        .collect()
}

/// The id of the computer called `machine`, by id or by name. Of several of one
/// name, the one that is online.
pub(crate) fn pick(list: &Value, machine: &str) -> Result<Id> {
    let all = rows(list);
    if let Some(named) = all.iter().find(|d| d.id.as_str() == machine) {
        return Ok(named.id.clone());
    }
    let called: Vec<&Device> = all
        .iter()
        .filter(|d| d.name.eq_ignore_ascii_case(machine))
        .collect();
    if let [one] = called[..] {
        return Ok(one.id.clone());
    }
    let online: Vec<&Device> = called.iter().copied().filter(|d| d.online()).collect();
    match online[..] {
        [one] => Ok(one.id.clone()),
        [] if called.is_empty() => {
            let names: Vec<&str> = all.iter().map(|d| d.name.as_str()).collect();
            bail!("no computer `{machine}`; there are: {}", names.join(", "))
        }
        [] => bail!("no computer called `{machine}` is online"),
        _ => {
            let ids: Vec<&str> = online.iter().map(|d| d.id.as_str()).collect();
            bail!(
                "{} computers called `{machine}` are online; name one of: {}",
                ids.len(),
                ids.join(", ")
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn id(text: &str) -> Id {
        Id::parse(text).unwrap()
    }

    #[test]
    fn a_computer_is_named_by_the_person_and_found_by_its_id() {
        let list = json!({"devices": [
            {"id": "dev_a1", "name": "isis", "state": "online"},
            {"id": "src_b2", "name": "ra", "state": "online"},
        ]});
        assert_eq!(pick(&list, "ISIS").unwrap(), id("dev_a1"));
        assert_eq!(pick(&list, "ra").unwrap(), id("src_b2"));
        assert_eq!(pick(&list, "src_b2").unwrap(), id("src_b2"));
        assert!(pick(&list, "van")
            .unwrap_err()
            .to_string()
            .contains("isis, ra"));
    }

    #[test]
    fn of_one_name_the_online_one_is_taken_and_two_online_need_an_id() {
        let row = |id: &str, state: &str| json!({"id": id, "name": "ra", "state": state});
        let one = json!({"devices": [row("dev_old", "offline"), row("src_new", "online")]});
        assert_eq!(pick(&one, "ra").unwrap(), id("src_new"));
        let two = json!({"devices": [
            row("dev_b2", "online"), row("src_c3", "online"), row("dev_d4", "offline"),
        ]});
        let why = pick(&two, "ra").unwrap_err().to_string();
        assert!(why.ends_with("name one of: dev_b2, src_c3"), "{why}");
        let none = json!({"devices": [row("dev_a", "offline"), row("src_b", "revoked")]});
        assert!(pick(&none, "ra")
            .unwrap_err()
            .to_string()
            .contains("online"));
    }

    #[test]
    fn only_an_id_the_cloud_issues_is_an_id() {
        for bad in ["", "dev_", "src_a/b", "usr_a", "dev_a b"] {
            assert!(Id::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_row_whose_id_the_cloud_did_not_issue_is_never_listed_or_dialled() {
        let list = json!({"devices": [
            {"id": "usr_1", "name": "isis", "state": "online"},
            {"name": "isis", "state": "online"},
            {"id": "dev_a", "name": "isis", "state": "offline"},
        ]});
        assert_eq!(rows(&list).len(), 1);
        assert_eq!(pick(&list, "isis").unwrap(), id("dev_a"));
        assert!(pick(&list, "usr_1").is_err());
        assert!(serde_json::from_str::<Id>("\"dev_../x\"").is_err());
    }
}
