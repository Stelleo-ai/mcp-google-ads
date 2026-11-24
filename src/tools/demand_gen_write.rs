//! Write tools proper to Demand Gen ad groups.
//!
//! A Demand Gen ad group differs from a Search one on three points, which is why
//! `create_ad_group` (always `SEARCH_STANDARD`) cannot create it:
//!
//! - it has no `type`;
//! - it is created audience grouped (`audienceSetting.useAudienceGrouped`, immutable):
//!   it then targets one `Audience` of the account (`AudienceInfo`), never a list or a
//!   segment directly, Google rejecting segment criteria on such an ad group;
//! - it chooses where it serves (`demandGenAdGroupSettings.channelControls`):
//!   either a channel strategy, or a selection of channels, at least one;
//! - with upgraded targeting (Google's default, set by `draft_campaign` for a
//!   `DEMAND_GEN` campaign), it carries its own locations and languages, the
//!   campaign carrying none. An existing campaign without upgraded targeting
//!   (`campaign.demand_gen_campaign_settings.upgraded_targeting` false, set once at
//!   creation) keeps them at the campaign level instead: `update_campaign`,
//!   `exclude_geo_target`, `remove_geo_target` and `remove_language_target` edit them.
//!
//! Its audiences go through `add_ad_group_audiences` (kind `AUDIENCE` for an
//! audience of the account), and any of its criteria is removed with
//! `remove_keywords`, which removes an ad group criterion by its ID.
//!
//! Sources: developers.google.com/google-ads/api/docs/demand-gen/channel-controls,
//! /reference/rpc/v25/AdGroup.DemandGenAdGroupSettings, /reference/rpc/v25/Campaign.DemandGenCampaignSettings.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashSet;

use crate::config::Config;
use crate::error::{McpGoogleAdsError, Result};
use crate::models::{AdStatus, NextActionHint};
use crate::safety::guards::check_blocked_operation;
use crate::safety::preview::{store_plan, ChangePlan};

/// A channel strategy of a Demand Gen ad group (`DemandGenChannelStrategyEnum`).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DemandGenChannelStrategy {
    /// Every channel: YouTube, Discover, Gmail, Display Network, Maps.
    AllChannels,
    /// Google's own channels only (YouTube, Discover, Gmail, Maps): no Display Network.
    AllOwnedAndOperatedChannels,
}

impl DemandGenChannelStrategy {
    pub fn as_api_str(&self) -> &'static str {
        match self {
            DemandGenChannelStrategy::AllChannels => "ALL_CHANNELS",
            DemandGenChannelStrategy::AllOwnedAndOperatedChannels => {
                "ALL_OWNED_AND_OPERATED_CHANNELS"
            }
        }
    }
}

/// The channels a Demand Gen ad group serves on (`DemandGenSelectedChannels`).
///
/// Every channel is sent, true or false: Google does not update a selection partially.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DemandGenSelectedChannelsInput {
    #[serde(default)]
    pub youtube_in_stream: bool,
    #[serde(default)]
    pub youtube_in_feed: bool,
    #[serde(default)]
    pub youtube_shorts: bool,
    #[serde(default)]
    pub discover: bool,
    #[serde(default)]
    pub gmail: bool,
    /// Google Display Network.
    #[serde(default)]
    pub display: bool,
    /// Google Maps; serves only with a location asset on the account.
    #[serde(default)]
    pub maps: bool,
}

impl DemandGenSelectedChannelsInput {
    fn fields(&self) -> [(&'static str, bool); 7] {
        [
            ("youtubeInStream", self.youtube_in_stream),
            ("youtubeInFeed", self.youtube_in_feed),
            ("youtubeShorts", self.youtube_shorts),
            ("discover", self.discover),
            ("gmail", self.gmail),
            ("display", self.display),
            ("maps", self.maps),
        ]
    }
}

/// Where a Demand Gen ad group serves: a channel strategy, or a selection of channels.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DemandGenChannelControlsInput {
    /// ALL_CHANNELS or ALL_OWNED_AND_OPERATED_CHANNELS. Exclusive with selected_channels.
    pub channel_strategy: Option<DemandGenChannelStrategy>,
    /// The channels served, at least one true. Exclusive with channel_strategy.
    pub selected_channels: Option<DemandGenSelectedChannelsInput>,
}

impl DemandGenChannelControlsInput {
    /// The `channelControls` JSON and its leaf update mask paths.
    fn to_api(self) -> Result<(serde_json::Value, Vec<String>)> {
        let prefix = "demandGenAdGroupSettings.channelControls";
        match (self.channel_strategy, self.selected_channels) {
            (Some(strategy), None) => Ok((
                json!({"channelStrategy": strategy.as_api_str()}),
                vec![format!("{prefix}.channelStrategy")],
            )),
            (None, Some(channels)) => {
                if !channels.fields().iter().any(|(_, on)| *on) {
                    return Err(McpGoogleAdsError::Validation(
                        "selected_channels selects at least one channel".to_string(),
                    ));
                }
                let mut selected = serde_json::Map::new();
                let mut mask = Vec::new();
                for (field, on) in channels.fields() {
                    selected.insert(field.to_string(), json!(on));
                    mask.push(format!("{prefix}.selectedChannels.{field}"));
                }
                Ok((
                    json!({"selectedChannels": serde_json::Value::Object(selected)}),
                    mask,
                ))
            }
            _ => Err(McpGoogleAdsError::Validation(
                "channel_controls sets exactly one of channel_strategy and selected_channels"
                    .to_string(),
            )),
        }
    }
}

/// Draft creating a Demand Gen ad group in an existing Demand Gen campaign.
///
/// The ad group has no `type`, and carries its channel controls. `status`
/// defaults to [`AdStatus::Paused`], as every other create tool.
///
/// Returns a ChangePlan preview that must be confirmed via `confirm_and_apply`.
pub fn create_demand_gen_ad_group(
    config: &Config,
    customer_id: &str,
    campaign_id: &str,
    ad_group_name: &str,
    channel_controls: DemandGenChannelControlsInput,
    optimized_targeting_enabled: Option<bool>,
    status: Option<AdStatus>,
) -> Result<serde_json::Value> {
    check_blocked_operation("create_demand_gen_ad_group", &config.safety)?;
    if ad_group_name.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "ad_group_name must not be empty".to_string(),
        ));
    }
    let (controls, _) = channel_controls.to_api()?;

    let cid = crate::client::GoogleAdsClient::normalize_customer_id(customer_id);
    let resolved_status = status.unwrap_or_default();
    let mut create = json!({
        "campaign": format!("customers/{}/campaigns/{}", cid, campaign_id),
        "name": ad_group_name,
        "status": resolved_status.as_api_str(),
        "demandGenAdGroupSettings": {"channelControls": controls},
        // Immutable: a Demand Gen ad group targets an `Audience` (AudienceInfo) only when
        // created audience grouped (developers.google.com/google-ads/api/docs/demand-gen/audience-targeting).
        "audienceSetting": {"useAudienceGrouped": true}
    });
    if let Some(optimized) = optimized_targeting_enabled {
        create["optimizedTargetingEnabled"] = json!(optimized);
    }

    let changes = json!({
        "campaign_id": campaign_id,
        "ad_group_name": ad_group_name,
        "channel_controls": channel_controls,
        "optimized_targeting_enabled": optimized_targeting_enabled,
        "status": resolved_status.as_api_str(),
    });
    let mut plan = ChangePlan::new(
        "create_demand_gen_ad_group".to_string(),
        "ad_group".to_string(),
        "new".to_string(),
        cid,
        changes,
        false,
        vec![json!({"adGroupOperation": {"create": create}})],
    )
    .with_status_after_apply(resolved_status);
    if resolved_status == AdStatus::Paused {
        plan = plan.with_next_action_hint(NextActionHint::enable_ad_group(
            "<resolve ad_group_id from confirm_and_apply response>",
        ));
    }

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// Draft updating a Demand Gen ad group: its name, its channel controls, its optimized targeting.
///
/// At least one must be given. Each one given is set and masked; the rest keeps its state.
///
/// Returns a ChangePlan preview that must be confirmed via `confirm_and_apply`.
pub fn update_demand_gen_ad_group(
    config: &Config,
    customer_id: &str,
    ad_group_id: &str,
    name: Option<&str>,
    channel_controls: Option<DemandGenChannelControlsInput>,
    optimized_targeting_enabled: Option<bool>,
) -> Result<serde_json::Value> {
    check_blocked_operation("update_demand_gen_ad_group", &config.safety)?;
    if name.is_none() && channel_controls.is_none() && optimized_targeting_enabled.is_none() {
        return Err(McpGoogleAdsError::Validation(
            "At least one of name, channel_controls or optimized_targeting_enabled must be provided"
                .to_string(),
        ));
    }
    if name == Some("") {
        return Err(McpGoogleAdsError::Validation(
            "name must not be empty".to_string(),
        ));
    }

    let cid = crate::client::GoogleAdsClient::normalize_customer_id(customer_id);
    let mut ad_group =
        json!({"resourceName": format!("customers/{}/adGroups/{}", cid, ad_group_id)});
    let mut mask: Vec<String> = Vec::new();
    if let Some(n) = name {
        ad_group["name"] = json!(n);
        mask.push("name".to_string());
    }
    if let Some(controls) = channel_controls {
        let (api, paths) = controls.to_api()?;
        ad_group["demandGenAdGroupSettings"] = json!({"channelControls": api});
        mask.extend(paths);
    }
    if let Some(optimized) = optimized_targeting_enabled {
        ad_group["optimizedTargetingEnabled"] = json!(optimized);
        mask.push("optimizedTargetingEnabled".to_string());
    }

    let changes = json!({
        "ad_group_id": ad_group_id,
        "name": name,
        "channel_controls": channel_controls,
        "optimized_targeting_enabled": optimized_targeting_enabled,
    });
    let plan = ChangePlan::new(
        "update_demand_gen_ad_group".to_string(),
        "ad_group".to_string(),
        ad_group_id.to_string(),
        cid,
        changes,
        false,
        vec![json!({"adGroupOperation": {"update": ad_group, "updateMask": mask.join(",")}})],
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

fn check_ids(what: &str, ids: &[String]) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
            return Err(McpGoogleAdsError::Validation(format!(
                "{what} must be numeric IDs, got '{id}'"
            )));
        }
        if !seen.insert(id) {
            return Err(McpGoogleAdsError::Validation(format!(
                "{what} lists '{id}' twice: Google rejects a duplicate criterion"
            )));
        }
    }
    Ok(())
}

/// Draft the locations (targeted or excluded) and languages of a Demand Gen ad group.
///
/// With upgraded targeting, a Demand Gen campaign targets its locations and
/// languages per ad group, as `AdGroupCriterion.location` and
/// `AdGroupCriterion.language`. Remove one with `remove_keywords` and its criterion ID.
/// A campaign without upgraded targeting keeps them at the campaign level: Google
/// rejects them on its ad groups.
///
/// Returns a ChangePlan preview that must be confirmed via `confirm_and_apply`.
pub fn add_ad_group_locations_and_languages(
    config: &Config,
    customer_id: &str,
    ad_group_id: &str,
    geo_target_ids: &[String],
    excluded_geo_target_ids: &[String],
    language_ids: &[String],
) -> Result<serde_json::Value> {
    check_blocked_operation("add_ad_group_locations_and_languages", &config.safety)?;
    if geo_target_ids.is_empty() && excluded_geo_target_ids.is_empty() && language_ids.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "Pass geo_target_ids, excluded_geo_target_ids and/or language_ids".to_string(),
        ));
    }
    check_ids("geo_target_ids", geo_target_ids)?;
    check_ids("excluded_geo_target_ids", excluded_geo_target_ids)?;
    check_ids("language_ids", language_ids)?;
    let targeted: HashSet<&String> = geo_target_ids.iter().collect();
    if let Some(both) = excluded_geo_target_ids
        .iter()
        .find(|id| targeted.contains(id))
    {
        return Err(McpGoogleAdsError::Validation(format!(
            "Location {both} is both targeted and excluded"
        )));
    }

    let cid = crate::client::GoogleAdsClient::normalize_customer_id(customer_id);
    let ad_group = format!("customers/{}/adGroups/{}", cid, ad_group_id);
    let mut operations: Vec<serde_json::Value> = Vec::new();
    for (ids, negative) in [(geo_target_ids, false), (excluded_geo_target_ids, true)] {
        for id in ids {
            operations.push(json!({
                "adGroupCriterionOperation": {
                    "create": {
                        "adGroup": ad_group,
                        "negative": negative,
                        "location": {"geoTargetConstant": format!("geoTargetConstants/{}", id)}
                    }
                }
            }));
        }
    }
    for id in language_ids {
        operations.push(json!({
            "adGroupCriterionOperation": {
                "create": {
                    "adGroup": ad_group,
                    "language": {"languageConstant": format!("languageConstants/{}", id)}
                }
            }
        }));
    }

    let changes = json!({
        "ad_group_id": ad_group_id,
        "geo_targets": geo_target_ids,
        "excluded_geo_targets": excluded_geo_target_ids,
        "languages": language_ids,
    });
    let plan = ChangePlan::new(
        "add_ad_group_locations_and_languages".to_string(),
        "ad_group_criterion".to_string(),
        ad_group_id.to_string(),
        cid,
        changes,
        false,
        operations,
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}
