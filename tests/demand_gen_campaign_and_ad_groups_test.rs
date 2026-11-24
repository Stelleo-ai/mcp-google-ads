//! A Demand Gen campaign is created with its own shape, which the Search tools
//! could not write (#22193):
//!
//! - the campaign: `DEMAND_GEN`, upgraded targeting (locations and languages on
//!   the ad groups), no networks, no default ad group, and the Target CPC strategy
//!   that only this type has;
//! - its ad groups: no `type`, and the channels they serve on
//!   (`demandGenAdGroupSettings.channelControls`);
//! - their locations, languages and audiences (an `Audience` of the account).
//!
//! The first test asserts what reaches the wire for the whole creation; the
//! others the operations of each plan and each rejection.

mod common;

use common::test_config;
use mcp_google_ads::config::Config;
use mcp_google_ads::models::AudienceKind;
use mcp_google_ads::safety::preview::get_plan;
use mcp_google_ads::tools::audiences::{add_ad_group_audiences, AdGroupAudienceInput};
use mcp_google_ads::tools::campaigns_write::{
    draft_campaign, update_campaign, DraftCampaignParams, UpdateCampaignParams,
};
use mcp_google_ads::tools::confirm::{confirm_and_apply, ConfirmApplyInput};
use mcp_google_ads::tools::demand_gen_write::{
    add_ad_group_locations_and_languages, create_demand_gen_ad_group, update_demand_gen_ad_group,
    DemandGenChannelControlsInput, DemandGenChannelStrategy, DemandGenSelectedChannelsInput,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn draft<'a>(config: &'a Config, channel_type: &'a str) -> DraftCampaignParams<'a> {
    DraftCampaignParams {
        config,
        customer_id: "1234567890",
        campaign_name: "Demand Gen",
        daily_budget: 30.0,
        bidding_strategy: "TARGET_CPC",
        target_cpa: None,
        target_roas: None,
        target_cpc: Some(0.45),
        channel_type,
        ad_group_name: "",
        keywords: vec![],
        geo_target_ids: vec![],
        language_ids: vec![],
        status: None,
        start_date_time: Some("2026-12-01 00:00:00"),
        end_date_time: Some("2026-12-31 23:59:59"),
        cpc_bid_ceiling: None,
        target_impression_share_location: None,
        target_impression_share_percent: None,
        network_settings: None,
        with_ad_group: false,
    }
}

fn youtube_and_display() -> DemandGenChannelControlsInput {
    DemandGenChannelControlsInput {
        channel_strategy: None,
        selected_channels: Some(DemandGenSelectedChannelsInput {
            youtube_in_stream: true,
            youtube_in_feed: true,
            youtube_shorts: true,
            display: true,
            ..Default::default()
        }),
    }
}

fn operations(preview: &serde_json::Value) -> Vec<serde_json::Value> {
    get_plan(preview["plan_id"].as_str().unwrap())
        .unwrap()
        .mutate_operations
}

fn error(result: mcp_google_ads::error::Result<serde_json::Value>) -> String {
    format!("{:?}", result.expect_err("rejected before any request"))
}

#[tokio::test]
async fn a_demand_gen_campaign_and_its_ad_group_reach_google_as_demand_gen() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v25/customers/1234567890/googleAds:mutate"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"mutateOperationResponses": []})),
        )
        .mount(&mock)
        .await;
    std::env::set_var("GOOGLE_ADS_API_BASE_URL", format!("{}/v25", mock.uri()));
    let config = test_config();

    let previews = [
        draft_campaign(&draft(&config, "DEMAND_GEN")).unwrap(),
        create_demand_gen_ad_group(
            &config,
            "1234567890",
            "555",
            "Video and display",
            youtube_and_display(),
            Some(false),
            None,
        )
        .unwrap(),
    ];
    for preview in &previews {
        confirm_and_apply(
            &config,
            ConfirmApplyInput {
                plan_id: preview["plan_id"].as_str().unwrap().to_string(),
                dry_run: false,
                ..Default::default()
            },
        )
        .await
        .expect("apply succeeds");
    }

    let requests = mock.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    let campaign_body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    let ops = campaign_body["mutateOperations"].as_array().unwrap();
    // Budget and campaign only: no location, no language, no default ad group.
    assert_eq!(ops.len(), 2);
    assert_eq!(
        ops[0]["campaignBudgetOperation"]["create"]["explicitlyShared"],
        false
    );
    let campaign = &ops[1]["campaignOperation"]["create"];
    assert_eq!(campaign["advertisingChannelType"], "DEMAND_GEN");
    assert_eq!(campaign["status"], "PAUSED");
    assert_eq!(
        campaign["demandGenCampaignSettings"]["upgradedTargeting"],
        true
    );
    assert_eq!(campaign["targetCpc"]["targetCpcMicros"], "450000");
    assert!(campaign.get("networkSettings").is_none());
    assert_eq!(campaign["startDateTime"], "2026-12-01 00:00:00");

    let ad_group_body: serde_json::Value = serde_json::from_slice(&requests[1].body).unwrap();
    let ad_group = &ad_group_body["mutateOperations"][0]["adGroupOperation"]["create"];
    assert_eq!(ad_group["campaign"], "customers/1234567890/campaigns/555");
    assert_eq!(ad_group["status"], "PAUSED");
    assert!(
        ad_group.get("type").is_none(),
        "a Demand Gen ad group has no type"
    );
    assert_eq!(ad_group["optimizedTargetingEnabled"], false);
    assert_eq!(ad_group["audienceSetting"]["useAudienceGrouped"], true);
    assert_eq!(
        ad_group["demandGenAdGroupSettings"]["channelControls"]["selectedChannels"],
        serde_json::json!({
            "youtubeInStream": true, "youtubeInFeed": true, "youtubeShorts": true,
            "discover": false, "gmail": false, "display": true, "maps": false
        })
    );
}

#[test]
fn a_demand_gen_campaign_carries_no_location_language_nor_default_ad_group() {
    let config = test_config();
    let mut with_location = draft(&config, "DEMAND_GEN");
    with_location.geo_target_ids = vec!["2250".to_string()];
    assert!(error(draft_campaign(&with_location)).contains("add_ad_group_locations_and_languages"));

    let mut with_ad_group = draft(&config, "DEMAND_GEN");
    with_ad_group.with_ad_group = true;
    assert!(error(draft_campaign(&with_ad_group)).contains("create_demand_gen_ad_group"));
}

#[test]
fn target_cpc_is_a_demand_gen_strategy_with_its_value() {
    let config = test_config();
    let mut search = draft(&config, "SEARCH");
    search.geo_target_ids = vec!["2250".to_string()];
    search.language_ids = vec!["1002".to_string()];
    assert!(
        error(draft_campaign(&search)).contains("TARGET_CPC only exists on a DEMAND_GEN campaign")
    );

    let mut without_value = draft(&config, "DEMAND_GEN");
    without_value.target_cpc = None;
    assert!(error(draft_campaign(&without_value)).contains("TARGET_CPC requires target_cpc"));

    // Switching an existing campaign to Target CPC masks its leaf.
    let preview = update_campaign(&UpdateCampaignParams {
        config: &config,
        customer_id: "1234567890",
        campaign_id: "555",
        bidding_strategy: Some("TARGET_CPC"),
        target_cpa: None,
        target_roas: None,
        target_cpc: Some(0.6),
        daily_budget: None,
        budget_resource_name: None,
        geo_target_ids: vec![],
        language_ids: vec![],
        start_date_time: None,
        end_date_time: None,
        cpc_bid_ceiling: None,
        target_impression_share_location: None,
        target_impression_share_percent: None,
    })
    .unwrap();
    let op = &operations(&preview)[0]["campaignOperation"];
    assert_eq!(op["update"]["targetCpc"]["targetCpcMicros"], "600000");
    assert_eq!(op["updateMask"], "targetCpc.targetCpcMicros");
}

#[test]
fn channel_controls_are_a_strategy_or_at_least_one_selected_channel() {
    let config = test_config();
    let none_selected = DemandGenChannelControlsInput {
        channel_strategy: None,
        selected_channels: Some(DemandGenSelectedChannelsInput::default()),
    };
    assert!(error(create_demand_gen_ad_group(
        &config,
        "1234567890",
        "555",
        "AG",
        none_selected,
        None,
        None
    ))
    .contains("at least one channel"));

    let both = DemandGenChannelControlsInput {
        channel_strategy: Some(DemandGenChannelStrategy::AllChannels),
        ..youtube_and_display()
    };
    assert!(error(create_demand_gen_ad_group(
        &config,
        "1234567890",
        "555",
        "AG",
        both,
        None,
        None
    ))
    .contains("exactly one of channel_strategy and selected_channels"));

    let neither = DemandGenChannelControlsInput {
        channel_strategy: None,
        selected_channels: None,
    };
    assert!(
        create_demand_gen_ad_group(&config, "1234567890", "555", "AG", neither, None, None)
            .is_err()
    );
}

#[test]
fn an_ad_group_update_masks_every_channel_it_sends() {
    let config = test_config();
    let to_strategy = update_demand_gen_ad_group(
        &config,
        "1234567890",
        "777",
        None,
        Some(DemandGenChannelControlsInput {
            channel_strategy: Some(DemandGenChannelStrategy::AllOwnedAndOperatedChannels),
            selected_channels: None,
        }),
        None,
    )
    .unwrap();
    let op = &operations(&to_strategy)[0]["adGroupOperation"];
    assert_eq!(
        op["update"]["demandGenAdGroupSettings"]["channelControls"]["channelStrategy"],
        "ALL_OWNED_AND_OPERATED_CHANNELS"
    );
    assert_eq!(
        op["updateMask"],
        "demandGenAdGroupSettings.channelControls.channelStrategy"
    );

    let to_channels = update_demand_gen_ad_group(
        &config,
        "1234567890",
        "777",
        Some("Renamed"),
        Some(youtube_and_display()),
        Some(true),
    )
    .unwrap();
    let op = &operations(&to_channels)[0]["adGroupOperation"];
    let mask: Vec<&str> = op["updateMask"].as_str().unwrap().split(',').collect();
    assert_eq!(
        mask.len(),
        9,
        "name, the seven channels, optimized targeting"
    );
    assert!(mask.contains(&"demandGenAdGroupSettings.channelControls.selectedChannels.maps"));
    assert!(mask.contains(&"optimizedTargetingEnabled"));

    assert!(update_demand_gen_ad_group(&config, "1234567890", "777", None, None, None).is_err());
}

#[test]
fn an_ad_group_carries_its_locations_and_languages() {
    let config = test_config();
    let preview = add_ad_group_locations_and_languages(
        &config,
        "1234567890",
        "777",
        &["2250".to_string()],
        &["20321".to_string()],
        &["1002".to_string()],
    )
    .unwrap();
    let created: Vec<serde_json::Value> = operations(&preview)
        .iter()
        .map(|op| op["adGroupCriterionOperation"]["create"].clone())
        .collect();
    assert_eq!(created.len(), 3);
    assert!(created
        .iter()
        .all(|c| c["adGroup"] == "customers/1234567890/adGroups/777"));
    assert_eq!(
        created[0]["location"]["geoTargetConstant"],
        "geoTargetConstants/2250"
    );
    assert_eq!(created[0]["negative"], false);
    assert_eq!(
        created[1]["location"]["geoTargetConstant"],
        "geoTargetConstants/20321"
    );
    assert_eq!(created[1]["negative"], true);
    assert_eq!(
        created[2]["language"]["languageConstant"],
        "languageConstants/1002"
    );

    let both = add_ad_group_locations_and_languages(
        &config,
        "1234567890",
        "777",
        &["2250".to_string()],
        &["2250".to_string()],
        &[],
    );
    assert!(error(both).contains("both targeted and excluded"));
    assert!(
        add_ad_group_locations_and_languages(&config, "1234567890", "777", &[], &[], &[]).is_err()
    );
}

#[test]
fn a_location_or_language_listed_twice_is_refused_before_google() {
    let config = test_config();
    let twice = add_ad_group_locations_and_languages(
        &config,
        "1234567890",
        "777",
        &[],
        &[],
        &["1002".to_string(), "1002".to_string()],
    );
    assert!(error(twice).contains("lists '1002' twice"));
}

#[test]
fn a_demand_gen_campaign_refuses_manual_cpc_and_target_impression_share() {
    let config = test_config();
    for strategy in ["MANUAL_CPC", "TARGET_IMPRESSION_SHARE"] {
        let mut params = draft(&config, "DEMAND_GEN");
        params.bidding_strategy = strategy;
        params.target_cpc = None;
        assert!(
            error(draft_campaign(&params)).contains("is not available on a DEMAND_GEN campaign")
        );
    }

    let mut maximize_with_target = draft(&config, "DEMAND_GEN");
    maximize_with_target.bidding_strategy = "MAXIMIZE_CONVERSIONS";
    maximize_with_target.target_cpc = None;
    maximize_with_target.target_cpa = Some(25.0);
    assert!(error(draft_campaign(&maximize_with_target)).contains("is the TARGET_CPA strategy"));
}

#[test]
fn an_audience_of_the_account_is_targeted_never_excluded() {
    let config = test_config();
    let audience = |negative| AdGroupAudienceInput {
        kind: AudienceKind::Audience,
        id: "3301".to_string(),
        negative,
    };
    let preview =
        add_ad_group_audiences(&config, "1234567890", "777", &[audience(false)], None, &[])
            .unwrap();
    let created = &operations(&preview)[0]["adGroupCriterionOperation"]["create"];
    assert_eq!(
        created["audience"]["audience"],
        "customers/1234567890/audiences/3301"
    );

    assert!(error(add_ad_group_audiences(
        &config,
        "1234567890",
        "777",
        &[audience(true)],
        None,
        &[]
    ))
    .contains("cannot be excluded"));
}
