//! Figures derived from one sidechain's records, and the L1 block pace from the
//! selected chain's headers.
use super::*;
use dataset::{Bid, records};
use protocol::{ProtocolQuery, collect};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use utoipa::IntoParams;

const BMM_WINDOWS: [u32; 3] = [24, 144, 1008];
/// Blocks over which `rate_recent` measures the change in votes.
const RECENT_BLOCKS: i64 = 144;

#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in=Query)]
pub struct StatsQuery {
    pub dataset: Option<Uuid>,
    /// Blocks in `series`: 144 (default) or 1008.
    pub window_blocks: Option<u32>,
}

fn sats(v: &Value) -> Option<u64> {
    match v {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_u64(),
        _ => None,
    }
}
fn int(v: &Value) -> Option<i64> {
    match v {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_i64(),
        _ => None,
    }
}
fn median(mut xs: Vec<u64>) -> Option<u64> {
    xs.sort_unstable();
    let n = xs.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(xs[n / 2]),
        _ => Some(xs[n / 2 - 1] / 2 + xs[n / 2] / 2 + (xs[n / 2 - 1] % 2 + xs[n / 2] % 2) / 2),
    }
}
fn tip_of(i: &ProtocolItem) -> Option<i64> {
    int(&i.data["observation_window"]["reference_tip_height"])
}
/// The id of a raw transaction: its double SHA-256, displayed reversed.
fn txid_of(raw_hex: &str) -> Option<String> {
    use sha2::{Digest, Sha256};
    let raw = hex::decode(raw_hex).ok()?;
    let mut id = Sha256::digest(Sha256::digest(&raw)).to_vec();
    id.reverse();
    Some(hex::encode(id))
}
fn reversed_hex(hex_text: &str) -> Option<String> {
    let mut bytes = hex::decode(hex_text).ok()?;
    bytes.reverse();
    Some(hex::encode(bytes))
}

pub async fn sidechain(
    pool: &PgPool,
    slot: i16,
    q: StatsQuery,
) -> Result<SidechainStats, StorageError> {
    let window = q.window_blocks.unwrap_or(144);
    if !(0..=255).contains(&slot) || !matches!(window, 144 | 1008) {
        return Err(StorageError::InvalidQuery);
    }
    let mut tx = snapshot(pool).await?;
    let d = dataset(&mut tx, q.dataset).await?;
    let c = protocol::context(&mut tx, &d).await?;
    let generated_at: DateTime<Utc> = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut *tx)
        .await?;
    let r = records(&mut tx, &c, slot, None, None).await?;
    // The latest reading of each bundle, to tell which are still pending.
    let (mut latest_bundles, bundles_cut) = collect(
        &mut tx,
        "withdrawal-bundles",
        &ProtocolQuery {
            slot: Some(slot),
            ..ProtocolQuery::default()
        },
        &c,
        1_000,
    )
    .await?;
    let state = protocol::current_state(&mut tx, &c).await?;
    finish_snapshot(tx).await?;
    if let Some(state) = &state {
        for i in &mut latest_bundles {
            i.is_current = protocol::current_of(state, i);
        }
    }
    // The tip of the latest complete reading that still holds a value, per family.
    let confirmed = |key: &str| {
        state
            .as_ref()
            .and_then(|s| protocol::reading_tip(s, &format!("{key}:{slot}")))
    };
    let truncated = [
        r.instances.1,
        r.deposits.1,
        r.treasury.1,
        r.withdrawals.1,
        r.commitments.1,
        r.bids.1,
        bundles_cut,
    ]
    .contains(&true);
    let anchor = c.anchor_height;
    let instance = r
        .instances
        .0
        .iter()
        .find(|i| i.is_current == Some(true))
        .or_else(|| {
            r.instances
                .0
                .iter()
                .filter(|i| i.is_current != Some(false))
                .max_by_key(|i| int(&i.data["sidechain"]["activation_height"]))
        });
    let activation_height = instance
        .and_then(|i| int(&i.data["sidechain"]["activation_height"]))
        .and_then(|h| i32::try_from(h).ok());

    let deposits = deposit_stats(&r.deposits.0, generated_at);
    let treasury_current = state.as_ref().and_then(|s| {
        let ctip = s.treasury.get(&u8::try_from(slot).ok()?)?.as_ref()?;
        // Protobuf omits a zero sequence number.
        Some(ctip.sequence_number.unwrap_or(0))
    });
    let treasury = treasury_stats(
        &r.treasury.0,
        &r.deposits.0,
        &r.withdrawals.0,
        treasury_current.and(confirmed("ctip")),
        treasury_current,
    );
    let committed = commitments_by_height(&r.commitments.0);
    let bmm = bmm_stats(
        &committed,
        anchor,
        activation_height.max(Some(d.activation_height)),
    );
    let bids = bid_stats(&r.bids.0);
    let withdrawals = withdrawal_stats(
        &latest_bundles,
        &r.withdrawals.0,
        &r.constants,
        confirmed("withdrawal_bundle_proposals"),
    );
    let series = series(&committed, &r.commitments.0, &r.bids.0, anchor, window);

    let mut notes = vec![
        "Block times are set by miners; periods measured with them are approximate.".to_owned(),
        "Bid figures count only bids the monitor saw before a block was mined; bids it missed, and fees paid outside L1, are not counted.".to_owned(),
        "A withdrawal's vote rate is a reading of the past, not a forecast: votes can go up or down by one per block.".to_owned(),
        "Treasury values after a paid withdrawal are known only when the monitor read that treasury output.".to_owned(),
    ];
    if matches!(
        c.state.as_str(),
        "catching_up" | "awaiting_data" | "ambiguous"
    ) {
        notes.push(format!(
            "The Observatory is {} right now; these figures may change once it settles.",
            c.state.replace('_', " ")
        ));
    }
    if truncated {
        notes.push("Some records were cut short, so counts are lower bounds.".to_owned());
    }
    Ok(SidechainStats {
        context: c,
        slot,
        generated_at,
        activation_height,
        deposits,
        treasury,
        bmm,
        bids,
        withdrawals,
        window_blocks: window,
        series,
        notes,
        truncated,
    })
}

fn deposit_stats(items: &[ProtocolItem], now: DateTime<Utc>) -> DepositStats {
    let values: Vec<u64> = items
        .iter()
        .filter_map(|i| sats(&i.data["value_sats"]))
        .collect();
    let within = |days: i64| {
        items
            .iter()
            .filter(|i| {
                i.block_time
                    .is_some_and(|t| t >= now - chrono::Duration::days(days))
            })
            .count() as u64
    };
    let newest = items.iter().max_by_key(|i| i.height);
    DepositStats {
        count: items.len() as u64,
        total_sats: values
            .iter()
            .map(|v| u128::from(*v))
            .sum::<u128>()
            .to_string(),
        median_sats: median(values.clone()).map(|v| v.to_string()),
        max_sats: values.iter().max().map(|v| v.to_string()),
        first_height: items.iter().filter_map(|i| i.height).min(),
        last_height: newest.and_then(|i| i.height),
        last_block_time: newest.and_then(|i| i.block_time),
        last_24h: within(1),
        last_7d: within(7),
        last_30d: within(30),
    }
}

/// Each deposit and paid withdrawal replaces the treasury output and raises its sequence by one.
fn treasury_stats(
    readings: &[ProtocolItem],
    deposits: &[ProtocolItem],
    withdrawals: &[ProtocolItem],
    confirmed_tip: Option<i64>,
    current_sequence: Option<u64>,
) -> TreasuryStats {
    let latest = readings.iter().max_by_key(|i| (tip_of(i), i.observed_at));
    let read_at = latest.and_then(tip_of);
    // The latest complete reading confirms this value only if it read the same output.
    let still_read = latest
        .and_then(|i| sats(&i.data["ctip"]["sequence_number"]))
        .is_some_and(|s| current_sequence == Some(s));
    let read: HashMap<u64, u64> = readings
        .iter()
        .filter_map(|i| {
            Some((
                sats(&i.data["ctip"]["sequence_number"])?,
                sats(&i.data["ctip"]["value_sats"])?,
            ))
        })
        .collect();
    struct Change {
        height: Option<i32>,
        sequence: Option<u64>,
        deposit: Option<u64>,
        txid: Option<String>,
    }
    let mut changes: Vec<Change> = deposits
        .iter()
        .map(|i| Change {
            height: i.height,
            sequence: sats(&i.data["sequence_number"]),
            deposit: sats(&i.data["value_sats"]),
            txid: i.data["outpoint"]["txid"].as_str().map(str::to_owned),
        })
        .chain(
            withdrawals
                .iter()
                .filter(|i| i.kind == "bundle_outcome")
                .filter_map(|i| {
                    let paid = &i.data["state"]["Succeeded"];
                    paid.is_object().then(|| Change {
                        height: i.height,
                        sequence: sats(&paid["sequence_number"]),
                        deposit: None,
                        txid: paid["transaction"].as_str().and_then(txid_of),
                    })
                }),
        )
        .collect();
    changes.sort_by_key(|c| (c.sequence.is_none(), c.sequence, c.height));
    let mut known: Option<u64> = None;
    let mut previous: Option<u64> = None;
    let steps = changes
        .into_iter()
        .map(|c| {
            // The first output (sequence 0) starts from an empty treasury.
            let before = if c.sequence == Some(0) {
                Some(0)
            } else if c.sequence.is_some()
                && previous.is_some()
                && c.sequence == previous.map(|p| p + 1)
            {
                known
            } else {
                None
            };
            let after = c
                .sequence
                .and_then(|s| read.get(&s).copied())
                .or_else(|| before.zip(c.deposit).map(|(b, d)| b + d));
            known = after;
            previous = c.sequence;
            TreasuryStep {
                height: c.height,
                sequence: c.sequence.map(|s| s.to_string()),
                change: if c.deposit.is_some() {
                    "deposit"
                } else {
                    "withdrawal"
                }
                .into(),
                delta_sats: c.deposit.map(|d| d.to_string()),
                value_after_sats: after.map(|v| v.to_string()),
                txid: c.txid,
            }
        })
        .collect();
    TreasuryStats {
        value_sats: latest.and_then(|i| i.data["ctip"]["value_sats"].as_str().map(str::to_owned)),
        sequence: latest
            .and_then(|i| sats(&i.data["ctip"]["sequence_number"]).map(|s| s.to_string())),
        read_at_tip_height: read_at.and_then(|h| i32::try_from(h).ok()),
        confirmed_at_tip_height: still_read
            .then(|| confirmed_tip.max(read_at))
            .flatten()
            .or(read_at)
            .and_then(|h| i32::try_from(h).ok()),
        quality: latest.map(|i| i.quality.clone()),
        steps,
    }
}

/// Whether each observed block on the selected chain committed to this slot; conflicting reports count as unobserved.
fn commitments_by_height(items: &[ProtocolItem]) -> BTreeMap<i32, Option<Option<String>>> {
    let mut by_height: BTreeMap<i32, Option<Option<String>>> = BTreeMap::new();
    for i in items.iter().filter(|i| i.membership == "selected") {
        let Some(h) = i.height else { continue };
        let value = i.data["bmm_commitment"].as_str().map(str::to_owned);
        by_height
            .entry(h)
            .and_modify(|v| {
                if v.as_ref() != Some(&value) {
                    *v = None;
                }
            })
            .or_insert(Some(value));
    }
    by_height
}
fn state_at(committed: &BTreeMap<i32, Option<Option<String>>>, h: i32) -> Option<bool> {
    committed
        .get(&h)
        .and_then(|v| v.as_ref())
        .map(Option::is_some)
}

fn bmm_stats(
    committed: &BTreeMap<i32, Option<Option<String>>>,
    anchor: Option<i32>,
    start: Option<i32>,
) -> BmmStats {
    let Some(anchor) = anchor else {
        return BmmStats {
            windows: vec![],
            since_activation: None,
            streak: 0,
            last_commit_height: None,
            blocks_since_last_commit: None,
            longest_gap: None,
        };
    };
    let count = |from: i32| {
        let (mut covered, mut present) = (0, 0);
        for h in from..=anchor {
            match state_at(committed, h) {
                Some(true) => {
                    covered += 1;
                    present += 1;
                }
                Some(false) => covered += 1,
                None => {}
            }
        }
        (covered, present)
    };
    let windows = BMM_WINDOWS
        .iter()
        .map(|&w| {
            let from = (anchor - w as i32 + 1).max(start.unwrap_or(0));
            let (covered, present) = count(from);
            BmmWindowStats {
                blocks: w,
                covered,
                present,
            }
        })
        .collect();
    let since_activation = start.filter(|s| *s <= anchor).map(|s| {
        let (covered, present) = count(s);
        BmmWindowStats {
            blocks: (anchor - s + 1) as u32,
            covered,
            present,
        }
    });
    let streak = (start.unwrap_or(0)..=anchor)
        .rev()
        .take_while(|h| state_at(committed, *h) == Some(true))
        .count() as u32;
    let last_commit_height = committed
        .iter()
        .rev()
        .find(|(h, v)| **h <= anchor && matches!(v, Some(Some(_))))
        .map(|(h, _)| *h);
    let mut longest_gap: Option<BmmGap> = None;
    let mut run: Option<(i32, i32)> = None;
    for h in start.unwrap_or(anchor)..=anchor {
        if state_at(committed, h) == Some(false) {
            run = Some(run.map_or((h, h), |(a, _)| (a, h)));
        } else {
            run = None;
        }
        if let Some((a, b)) = run
            && longest_gap
                .as_ref()
                .is_none_or(|g| (b - a + 1) as u32 > g.blocks)
        {
            longest_gap = Some(BmmGap {
                from_height: a,
                to_height: b,
                blocks: (b - a + 1) as u32,
            });
        }
    }
    BmmStats {
        windows,
        since_activation,
        streak,
        last_commit_height,
        blocks_since_last_commit: last_commit_height.map(|h| anchor - h),
        longest_gap,
    }
}

fn bid_stats(bids: &[Bid]) -> BidStats {
    let values: Vec<u64> = bids
        .iter()
        .filter_map(|b| b.bid_sats.as_deref()?.parse().ok())
        .collect();
    let last = bids.iter().max_by_key(|b| (b.height, b.last_seen));
    let parents: std::collections::HashSet<_> =
        bids.iter().map(|b| (b.height, b.hash.clone())).collect();
    BidStats {
        count: bids.len() as u64,
        parent_blocks: parents.len() as u64,
        median_sats: median(values.clone()).map(|v| v.to_string()),
        max_sats: values.iter().max().map(|v| v.to_string()),
        last_parent_height: last.and_then(|b| b.height),
        last_sats: last.and_then(|b| b.bid_sats.clone()),
        next_block_observed: bids.iter().filter(|b| b.committed.is_some()).count() as u64,
        committed_next_block: bids.iter().filter(|b| b.committed == Some(true)).count() as u64,
    }
}

fn withdrawal_stats(
    latest: &[ProtocolItem],
    changes: &[ProtocolItem],
    constants: &Value,
    confirmed_tip: Option<i64>,
) -> WithdrawalStats {
    let threshold = int(&constants["withdrawal_bundle_inclusion_threshold"]);
    let max_age = int(&constants["withdrawal_bundle_max_age"]);
    let outcome = |state: &str| {
        changes
            .iter()
            .filter(|i| i.kind == "bundle_outcome" && i.data["state"].get(state).is_some())
            .count() as u64
    };
    let pending = latest
        .iter()
        .filter(|i| i.kind == "bundle" && i.is_current != Some(false))
        .map(|i| {
            let b = &i.data["bundle"];
            let votes = int(&b["vote_count"]);
            let proposal = int(&b["proposal_height"]);
            // A reading keeps the tip where its value was first seen. While the latest complete
            // reading still lists the bundle, its value held at that reading's tip too; the tip
            // is not extrapolated past it, since votes may change in blocks not yet read.
            let read_at = tip_of(i);
            let tip = if i.is_current == Some(true) {
                confirmed_tip.max(read_at)
            } else {
                read_at
            };
            let age = tip.zip(proposal).map(|(t, p)| t - p);
            let needed = threshold.zip(votes).map(|(t, v)| (t + 1 - v).max(0));
            let blocks_left = max_age.zip(age).map(|(m, a)| m - a);
            let rate_since_proposal = votes
                .zip(age)
                .filter(|(_, a)| *a > 0)
                .map(|(v, a)| v as f64 / a as f64);
            // Vote changes of this bundle, oldest first, by the tip they were read at.
            let mut readings: Vec<(i64, i64)> = changes
                .iter()
                .filter(|c| c.kind == "bundle" && c.entity_id == i.entity_id)
                .filter_map(|c| Some((tip_of(c)?, int(&c.data["bundle"]["vote_count"])?)))
                .collect();
            readings.sort_unstable();
            let rate_recent = tip.zip(votes).and_then(|(t, v)| {
                let target = t - RECENT_BLOCKS;
                let base = readings
                    .iter()
                    .rev()
                    .find(|(h, _)| *h <= target)
                    .or(readings.first())?;
                (t > base.0).then(|| (v - base.1) as f64 / (t - base.0) as f64)
            });
            let rate = rate_recent.or(rate_since_proposal);
            let blocks_to_pass_at_rate = needed.zip(rate).and_then(|(n, r)| {
                if n == 0 {
                    Some(0)
                } else {
                    (r > 0.0).then(|| (n as f64 / r).ceil() as i64)
                }
            });
            let stored = b["m6id"].as_str();
            BundleProjection {
                m6id_onchain: stored.and_then(reversed_hex),
                m6id_txid_order: stored.map(str::to_owned),
                proposal_height: proposal.and_then(|h| i32::try_from(h).ok()),
                votes,
                read_at_tip_height: read_at.and_then(|h| i32::try_from(h).ok()),
                confirmed_at_tip_height: tip.and_then(|h| i32::try_from(h).ok()),
                quality: i.quality.clone(),
                threshold,
                needed,
                age,
                max_age,
                expires_after_height: proposal.zip(max_age).map(|(p, m)| p + m),
                blocks_left,
                rate_since_proposal,
                rate_recent,
                blocks_to_pass_at_rate,
                can_still_pass: needed.zip(blocks_left).map(|(n, l)| n <= l),
                passes_at_rate: blocks_to_pass_at_rate
                    .zip(blocks_left)
                    .map(|(n, l)| n <= l)
                    .or(rate.map(|_| false)),
            }
        })
        .collect();
    WithdrawalStats {
        pending,
        submitted: outcome("Submitted"),
        succeeded: outcome("Succeeded"),
        failed: outcome("Failed"),
    }
}

fn series(
    committed: &BTreeMap<i32, Option<Option<String>>>,
    commitments: &[ProtocolItem],
    bids: &[Bid],
    anchor: Option<i32>,
    window: u32,
) -> Vec<StatsBlock> {
    let Some(anchor) = anchor else { return vec![] };
    let from = anchor - window as i32 + 1;
    let hashes: HashMap<i32, String> = commitments
        .iter()
        .filter(|i| i.membership == "selected" && i.height.is_some_and(|h| h >= from))
        .filter_map(|i| Some((i.height?, i.hash.clone()?)))
        .collect();
    let mut offered: HashMap<i32, Vec<&Bid>> = HashMap::new();
    for b in bids {
        if let Some(h) = b.height.filter(|h| *h + 1 >= from) {
            offered.entry(h + 1).or_default().push(b);
        }
    }
    (from..=anchor)
        .rev()
        .map(|h| {
            let for_block = offered.get(&h).map(Vec::as_slice).unwrap_or_default();
            let top = for_block
                .iter()
                .filter_map(|b| b.bid_sats.as_deref()?.parse::<u64>().ok())
                .max();
            let commitment = committed.get(&h).and_then(|v| v.as_ref());
            StatsBlock {
                height: h,
                hash: hashes.get(&h).cloned(),
                committed: commitment.map(Option::is_some),
                bids: for_block.len() as u32,
                top_bid_sats: top.map(|v| v.to_string()),
                bid_committed: (!for_block.is_empty())
                    .then_some(commitment)
                    .flatten()
                    .map(|c| {
                        for_block
                            .iter()
                            .any(|b| c.is_some() && b.critical_hash == *c)
                    }),
            }
        })
        .collect()
}

#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in=Query)]
pub struct NetworkQuery {
    pub dataset: Option<Uuid>,
    /// Blocks to measure pace and hashrate over: 144 (default), 1008 or 2016.
    pub window_blocks: Option<u32>,
}
const TARGET_SPACING: i64 = 600;

/// eCash mainnet sets every block's difficulty with aserti3-2d from this height on
/// (`ecash-com/bitcoin` fbe09f6a: `consensus.ecash_asert_height` in `src/kernel/chainparams.cpp`,
/// `GetNextASERTWorkRequired` in `src/pow.cpp`). The block before it is the anchor.
const ECASH_MAINNET_ASERT_HEIGHT: i32 = 987_840;
const ASERT_HALF_LIFE: i64 = 2 * 24 * 60 * 60;

/// Whether ASERT sets the difficulty of the block at `height`.
fn asert_active(network_id: &str, height: i32) -> bool {
    network_id == "mainnet" && height >= ECASH_MAINNET_ASERT_HEIGHT
}

/// How far the chain has drifted from the schedule when the block after `tip_height` is mined,
/// as the node computes it: time from the anchor's parent to the tip, minus the target spacing
/// for each block from the anchor to the next block.
fn asert_offset(schedule_start: i64, tip_time: i64, tip_height: i32) -> i64 {
    let blocks = i64::from(tip_height) - i64::from(ECASH_MAINNET_ASERT_HEIGHT - 1) + 1;
    tip_time - schedule_start - TARGET_SPACING * blocks
}

/// The next block's difficulty relative to the anchor's for a schedule offset.
fn asert_factor(offset: i64) -> f64 {
    (-(offset as f64) / ASERT_HALF_LIFE as f64).exp2()
}

/// The lowest difficulty eCash mainnet allows: its proof-of-work limit, a target of 2^224 − 1
/// (`consensus.powLimit` in `src/kernel/chainparams.cpp`), is 0xffff·2^208 / (2^224 − 1) on the
/// usual scale. ASERT never sets an easier target than that.
const ECASH_MAINNET_MIN_DIFFICULTY: f64 = 65535.0 / 65536.0;

/// The next block's difficulty from the anchor's and the schedule offset, bounded by the
/// proof-of-work limit as the node bounds the target.
fn asert_next_difficulty(anchor_difficulty: f64, offset: i64) -> f64 {
    (anchor_difficulty * asert_factor(offset)).max(ECASH_MAINNET_MIN_DIFFICULTY)
}

/// How a network retargets at a height. Bitcoin, Betanet and eCash before its fork adjust every
/// 2,016 blocks by the measured pace, at most ×4 either way. eCash mainnet from its fork to block
/// 987,839 adjusts every 288 blocks and moves the target a seventh of the way: new = old × (6T + A) / 7T
/// (`ecash-com/bitcoin` 5bd8690, `src/pow.cpp`). From 987,840 it uses ASERT instead (`asert_active`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct RetargetRule {
    interval: i32,
    dampened: bool,
}

fn retarget_rule(network_id: &str, activation_height: i32, height: i32) -> RetargetRule {
    if network_id == "mainnet" && height >= activation_height {
        RetargetRule {
            interval: 288,
            dampened: true,
        }
    } else {
        RetargetRule {
            interval: 2016,
            dampened: false,
        }
    }
}

impl RetargetRule {
    /// The first block of the epoch `height` is in.
    fn epoch_start(self, height: i32) -> i32 {
        height - height % self.interval
    }

    /// The difficulty factor the retarget would apply at `mean` seconds per block. With
    /// r = T/A limited to 0.25–4, that is r, or 7r / (6r + 1) when dampened (0.7–1.12).
    fn adjustment(self, mean: f64) -> f64 {
        let r = (TARGET_SPACING as f64 / mean).clamp(0.25, 4.0);
        if self.dampened {
            7.0 * r / (6.0 * r + 1.0)
        } else {
            r
        }
    }
}

/// The usual difficulty scale: work × 0xffff / 2^48, since difficulty 1 is 2^48/0xffff hashes.
fn difficulty(work: &str) -> Option<f64> {
    let w: f64 = work.parse().ok()?;
    Some(w * 65535.0 / 2f64.powi(48))
}

/// Mean and median interval and estimated hashrate of blocks, newest first. The oldest
/// block only supplies the time the next one's interval starts from.
fn pace(series: &[NetworkBlock]) -> (Option<f64>, Option<f64>, Option<f64>) {
    let mut intervals: Vec<i64> = series.iter().filter_map(|b| b.interval_seconds).collect();
    let mean = (!intervals.is_empty())
        .then(|| intervals.iter().sum::<i64>() as f64 / intervals.len() as f64);
    intervals.sort_unstable();
    let median = match intervals.len() {
        0 => None,
        n if n % 2 == 1 => Some(intervals[n / 2] as f64),
        n => Some((intervals[n / 2 - 1] + intervals[n / 2]) as f64 / 2.0),
    };
    let hashrate = match (series.first(), series.last()) {
        (Some(newest), Some(oldest)) if newest.height > oldest.height => {
            let seconds = newest
                .block_time
                .zip(oldest.block_time)
                .map(|(a, b)| (a - b).num_seconds());
            let work: f64 = series[..series.len() - 1]
                .iter()
                .filter_map(|b| b.block_work.as_deref()?.parse::<f64>().ok())
                .sum();
            seconds.filter(|s| *s > 0).map(|s| work / s as f64)
        }
        _ => None,
    };
    (mean, median, hashrate)
}

/// The pace of the window's current-epoch blocks, when the window also holds blocks of an
/// earlier difficulty. The block before the epoch bounds the first interval and the hashrate span.
fn epoch_pace(series: &[NetworkBlock], epoch_start: i32) -> Option<EpochPace> {
    let inside = series
        .iter()
        .take_while(|b| b.height >= epoch_start)
        .count();
    let before = series.get(inside)?;
    let work = |b: &NetworkBlock| b.block_work.as_deref()?.parse::<f64>().ok();
    let change = work(&series[0])
        .zip(work(before))
        .map(|(now, then)| now / then);
    if inside == 0 || change.is_some_and(|c| (c - 1.0).abs() < 1e-9) {
        return None;
    }
    let mut epoch: Vec<NetworkBlock> = series[..=inside].to_vec();
    // The interval into the block before the epoch belongs to the earlier difficulty.
    epoch[inside].interval_seconds = None;
    let (interval_mean_seconds, interval_median_seconds, hashrate_hps) = pace(&epoch);
    Some(EpochPace {
        from_height: epoch_start,
        blocks: inside as u32,
        difficulty_change: change,
        interval_mean_seconds,
        interval_median_seconds,
        hashrate_hps,
    })
}

pub async fn network(pool: &PgPool, q: NetworkQuery) -> Result<NetworkResponse, StorageError> {
    let window = q.window_blocks.unwrap_or(144);
    if !matches!(window, 144 | 1008 | 2016) {
        return Err(StorageError::InvalidQuery);
    }
    let mut tx = snapshot(pool).await?;
    let data = dataset(&mut tx, q.dataset).await?;
    let mut meta = response_meta(&mut tx, &data).await?;
    let branch = blocks::branch(&mut tx, data.dataset_id).await?;
    meta.data_as_of_event_id = branch
        .processed_events
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0);
    let header = "SELECT h.height,h.hash,h.block_time,h.chain_work::text AS work,h.block_work::text AS per_block_work FROM projection.chain_members m JOIN LATERAL(SELECT * FROM projection.chain_headers h WHERE (h.dataset_id,h.generation,h.hash)=(m.dataset_id,m.generation,m.hash) LIMIT 1) h ON true WHERE m.dataset_id=$1 AND m.generation=$2";
    // One block more than the window, for the first interval.
    let rows = sqlx::query(&format!("{header} ORDER BY m.height DESC LIMIT $3"))
        .bind(data.dataset_id)
        .bind(meta.projection_generation)
        .bind(i64::from(window) + 1)
        .fetch_all(&mut *tx)
        .await?;
    let mut series = rows
        .into_iter()
        .map(|r| -> Result<NetworkBlock, sqlx::Error> {
            let work: Option<String> = r.try_get("per_block_work")?;
            Ok(NetworkBlock {
                height: r.try_get("height")?,
                hash: r.try_get("hash")?,
                block_time: r.try_get("block_time")?,
                chain_work: r.try_get("work")?,
                difficulty: work.as_deref().and_then(difficulty),
                block_work: work,
                interval_seconds: None,
                bids: None,
                bid_slots: None,
                bid_total_sats: None,
                top_bid_sats: None,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    for i in 0..series.len().saturating_sub(1) {
        if series[i].height == series[i + 1].height + 1 {
            series[i].interval_seconds = series[i]
                .block_time
                .zip(series[i + 1].block_time)
                .map(|(a, b)| (a - b).num_seconds());
        }
    }
    let tip = series.first().cloned();
    let asert = match &tip {
        Some(t) if asert_active(&data.network_id, t.height + 1) => {
            let anchor_height = ECASH_MAINNET_ASERT_HEIGHT - 1;
            let rows = sqlx::query(&format!(
                "SELECT height,block_time,per_block_work FROM ({header} AND m.height=ANY($3)) x"
            ))
            .bind(data.dataset_id)
            .bind(meta.projection_generation)
            .bind(vec![anchor_height - 1, anchor_height])
            .fetch_all(&mut *tx)
            .await?;
            let mut start_time: Option<DateTime<Utc>> = None;
            let mut anchor_difficulty = None;
            for r in rows {
                let height: i32 = r.try_get("height")?;
                if height == anchor_height {
                    let work: Option<String> = r.try_get("per_block_work")?;
                    anchor_difficulty = work.as_deref().and_then(difficulty);
                } else {
                    start_time = r.try_get("block_time")?;
                }
            }
            let offset = start_time
                .zip(t.block_time)
                .map(|(s, b)| asert_offset(s.timestamp(), b.timestamp(), t.height));
            let next_difficulty = anchor_difficulty
                .zip(offset)
                .map(|(d, o)| asert_next_difficulty(d, o));
            let factor = match (next_difficulty, anchor_difficulty) {
                (Some(n), Some(d)) if d > 0.0 => Some(n / d),
                _ => offset.map(asert_factor),
            };
            Some(AsertSchedule {
                activation_height: ECASH_MAINNET_ASERT_HEIGHT,
                anchor_height,
                anchor_difficulty,
                schedule_start_time: start_time,
                half_life_seconds: ASERT_HALF_LIFE,
                target_spacing_seconds: TARGET_SPACING,
                schedule_offset_seconds: offset,
                next_difficulty_factor: factor,
                next_difficulty,
            })
        }
        _ => None,
    };
    let retarget = match &tip {
        Some(_) if asert.is_some() => None,
        Some(t) => {
            let rule = retarget_rule(&data.network_id, data.activation_height, t.height);
            let start = rule.epoch_start(t.height);
            let start_time: Option<DateTime<Utc>> = sqlx::query_scalar(&format!(
                "SELECT block_time FROM ({header} AND m.height=$3) x"
            ))
            .bind(data.dataset_id)
            .bind(meta.projection_generation)
            .bind(start)
            .fetch_optional(&mut *tx)
            .await?
            .flatten();
            let into = t.height - start;
            let mean = start_time
                .zip(t.block_time)
                .filter(|_| into > 0)
                .map(|(a, b)| (b - a).num_seconds() as f64 / f64::from(into));
            Some(RetargetEpoch {
                interval_blocks: rule.interval,
                target_spacing_seconds: TARGET_SPACING,
                epoch_start_height: start,
                next_retarget_height: start + rule.interval,
                blocks_into_epoch: into,
                blocks_remaining: start + rule.interval - t.height,
                epoch_start_time: start_time,
                mean_spacing_seconds: mean,
                // On mainnet the epoch that ends at 987,840 hands over to ASERT, which does not
                // use the epoch's pace: no estimate for it.
                estimated_adjustment: mean
                    .filter(|m| *m > 0.0 && !asert_active(&data.network_id, start + rule.interval))
                    .map(|m| rule.adjustment(m)),
            })
        }
        None => None,
    };
    if let (Some(newest), Some(oldest)) = (series.first(), series.last()) {
        let c = protocol::context(&mut tx, &data).await?;
        let cut = c
            .source_event_cut
            .as_ref()
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        let build = c.build_id.as_ref().and_then(|v| v.parse::<i64>().ok());
        // Distinct bids per parent block, however many samples contained them, from the same cut as the lists. An
        // auction counts once it was sampled within the cut: EXISTS, because joining every sample multiplied each
        // auction by its re-reads before the DISTINCT.
        let rows = sqlx::query("WITH b AS (SELECT DISTINCT f.height,r->>'txid' AS txid,(r->>'sidechain_number')::int AS slot,(r->>'bid_sats')::numeric AS sats
              FROM projection.protocol_facts f
              CROSS JOIN LATERAL jsonb_array_elements(f.data->'requests') r
             WHERE f.dataset_id=$1 AND f.generation=$2 AND f.kind='auction' AND f.error IS NULL AND f.event_id<=$3
               AND EXISTS(SELECT 1 FROM ingest.event_observations o WHERE o.dataset_id=f.dataset_id AND o.source_event_id=f.event_id
                           AND o.observation_id<=coalesce((SELECT (cut->>'observations')::bigint FROM ops.protocol_builds WHERE build_id=$4),0))
               AND f.height BETWEEN $5 AND $6
               AND EXISTS(SELECT 1 FROM projection.chain_members m WHERE m.dataset_id=f.dataset_id AND m.generation=f.generation AND m.hash=f.hash))
            SELECT height+1 AS for_height,count(*) AS bids,count(DISTINCT slot) AS slots,sum(sats)::text AS total,max(sats)::text AS top FROM b GROUP BY height")
            .bind(data.dataset_id)
            .bind(meta.projection_generation)
            .bind(cut)
            .bind(build)
            .bind(oldest.height - 1)
            .bind(newest.height - 1)
            .fetch_all(&mut *tx)
            .await?;
        let mut by_height = HashMap::new();
        for r in rows {
            by_height.insert(r.try_get::<i32, _>("for_height")?, r);
        }
        for b in &mut series {
            if let Some(r) = by_height.get(&b.height) {
                b.bids = u32::try_from(r.try_get::<i64, _>("bids")?).ok();
                b.bid_slots = u32::try_from(r.try_get::<i64, _>("slots")?).ok();
                b.bid_total_sats = r.try_get("total")?;
                b.top_bid_sats = r.try_get("top")?;
            }
        }
    }
    finish_snapshot(tx).await?;
    // The extra block only supplies the first interval.
    series.truncate(window as usize);
    let (interval_mean_seconds, interval_median_seconds, hashrate_hps) = pace(&series);
    let current_epoch = retarget
        .as_ref()
        .and_then(|r| epoch_pace(&series, r.epoch_start_height));
    let adjustment_note = if asert.is_some() {
        "Difficulty follows ASERT: it changes on every block, from the anchor's difficulty and the drift from one block per 10 minutes since it, halving for each 2 days behind schedule."
    } else {
        "The retarget estimate assumes the rest of the epoch keeps the pace so far; early in an epoch it is noisy."
    };
    Ok(NetworkResponse {
        meta,
        branch,
        tip,
        window_blocks: window,
        blocks: series.len() as u32,
        interval_mean_seconds,
        interval_median_seconds,
        hashrate_hps,
        retarget,
        current_epoch,
        asert,
        series,
        notes: vec![
            "Block times are set by miners and need not increase, so intervals can be negative and the hashrate is an estimate.".to_owned(),
            "Difficulty is block work × 65535 / 2^48, from each header's target.".to_owned(),
            adjustment_note.to_owned(),
            "Bids count only those the monitor saw before each block was mined.".to_owned(),
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn median_of_even_and_odd() {
        assert_eq!(median(vec![]), None);
        assert_eq!(median(vec![5, 1, 3]), Some(3));
        assert_eq!(median(vec![4, 1, 3, 2]), Some(2));
        assert_eq!(median(vec![1, 2]), Some(1));
        assert_eq!(median(vec![3, 5]), Some(4));
    }
    /// Thunder's pending bundle at the audited anchor 973,751: its 660 votes were first read
    /// at tip 973,749 and the latest complete reading, at 973,751, still found them.
    fn thunder_bundle(is_current: Option<bool>) -> ProtocolItem {
        let mut item: ProtocolItem = serde_json::from_value(serde_json::json!({
            "id": "-1:00000000000000229642:0:0",
            "entity_id": "9:d4ceb030ae2c52506c3b058d5904682319ba620d48dcb69fe5c7dd72ec9f76aa:observed:970438",
            "kind": "bundle", "slot": 9, "hash": null, "height": null,
            "observed_at": null, "first_observed_at": null, "block_time": null,
            "quality": "tip_matched", "membership": "not_applicable", "is_current": null,
            "evidence": [], "issue": null,
            "data": {
                "bundle": {"m6id": "d4ceb030ae2c52506c3b058d5904682319ba620d48dcb69fe5c7dd72ec9f76aa", "proposal_height": 970438, "vote_count": 660},
                "observation_window": {"reference_tip_height": 973749}
            }
        }))
        .unwrap();
        item.is_current = is_current;
        item
    }
    fn betanet_constants() -> Value {
        serde_json::json!({"withdrawal_bundle_inclusion_threshold": 13150, "withdrawal_bundle_max_age": 26300})
    }
    #[test]
    fn current_bundle_is_measured_at_its_latest_confirmation() {
        let stats = withdrawal_stats(
            &[thunder_bundle(Some(true))],
            &[],
            &betanet_constants(),
            Some(973_751),
        );
        let b = &stats.pending[0];
        assert_eq!(b.read_at_tip_height, Some(973_749));
        assert_eq!(b.confirmed_at_tip_height, Some(973_751));
        assert_eq!(b.age, Some(3_313));
        assert_eq!(b.blocks_left, Some(22_987));
        assert_eq!(b.needed, Some(12_491));
        assert_eq!(b.expires_after_height, Some(996_738));
    }
    #[test]
    fn unconfirmed_bundle_stays_at_its_reading() {
        for current in [None, Some(false)] {
            let b = &withdrawal_stats(
                &[thunder_bundle(current)],
                &[],
                &betanet_constants(),
                Some(973_751),
            )
            .pending;
            if current == Some(false) {
                assert!(b.is_empty());
                continue;
            }
            assert_eq!(b[0].age, Some(3_311));
            assert_eq!(b[0].confirmed_at_tip_height, Some(973_749));
        }
    }
    #[test]
    fn hashless_reading_is_current_while_the_state_lists_it() {
        let state: pulse_source::observations::State = serde_json::from_value(serde_json::json!({
            "semantics_supported": false, "active_complete": true, "proposals_complete": true,
            "active": {}, "proposals": {}, "treasury": {}, "bundle_complete": [9],
            "observation_windows": {"withdrawal_bundle_proposals:9": {"reference_tip_height": 973751}},
            "bundles": {"9:d4ceb030ae2c52506c3b058d5904682319ba620d48dcb69fe5c7dd72ec9f76aa": {
                "attempt_id": "9:d4ceb030ae2c52506c3b058d5904682319ba620d48dcb69fe5c7dd72ec9f76aa:observed:970438",
                "bundle": {"m6id": "d4ceb030ae2c52506c3b058d5904682319ba620d48dcb69fe5c7dd72ec9f76aa", "proposal_height": 970438, "vote_count": 660},
                "evidence": []
            }}
        }))
        .unwrap();
        assert_eq!(
            protocol::current_of(&state, &thunder_bundle(None)),
            Some(true)
        );
        assert_eq!(
            protocol::reading_tip(&state, "withdrawal_bundle_proposals:9"),
            Some(973_751)
        );
        let mut gone = thunder_bundle(None);
        gone.entity_id = Some("9:00:observed:1".into());
        assert_eq!(protocol::current_of(&state, &gone), Some(false));
        let mut unread = gone.clone();
        unread.slot = Some(4);
        assert_eq!(protocol::current_of(&state, &unread), None);
    }
    /// Blocks newest first, `spacing` seconds apart, with Betanet's work before and after the
    /// ×4 retarget at 973,728.
    fn blocks(top: i32, count: i32, spacing: &dyn Fn(i32) -> i64) -> Vec<NetworkBlock> {
        let mut time = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
        (0..count)
            .map(|k| {
                let height = top - k;
                let gap = spacing(height);
                let b = NetworkBlock {
                    height,
                    hash: format!("{height:064x}"),
                    block_time: Some(time),
                    chain_work: None,
                    block_work: Some(
                        if height >= 973_728 {
                            "45858218460663607040"
                        } else {
                            "11464554615165901760"
                        }
                        .into(),
                    ),
                    difficulty: None,
                    interval_seconds: Some(gap),
                    bids: None,
                    bid_slots: None,
                    bid_total_sats: None,
                    top_bid_sats: None,
                };
                time -= chrono::Duration::seconds(gap);
                b
            })
            .collect()
    }
    #[test]
    fn a_window_across_a_retarget_reports_the_current_epoch_apart() {
        // 24 blocks of the new epoch every 4,800 s after 120 blocks every 240 s.
        let series = blocks(973_751, 144, &|h| if h >= 973_728 { 4_800 } else { 240 });
        let (mean, _, hashrate) = pace(&series);
        let epoch = epoch_pace(&series, 973_728).expect("the window crosses the retarget");
        assert_eq!(epoch.blocks, 24);
        assert_eq!(epoch.difficulty_change, Some(4.0));
        assert_eq!(epoch.interval_mean_seconds, Some(4_800.0));
        assert_eq!(epoch.interval_median_seconds, Some(4_800.0));
        let expected = 45_858_218_460_663_607_040.0 / 4_800.0;
        assert!((epoch.hashrate_hps.unwrap() / expected - 1.0).abs() < 1e-12);
        // The whole window looks several times faster than the epoch it ends in.
        assert!(mean.unwrap() < 1_200.0 && hashrate.unwrap() > expected);
    }
    #[test]
    fn a_window_inside_one_difficulty_needs_no_epoch_figures() {
        let series = blocks(973_751, 20, &|_| 600);
        assert!(epoch_pace(&series, 973_728).is_none());
        let mut same = blocks(973_751, 40, &|_| 600);
        for b in &mut same {
            b.block_work = Some("45858218460663607040".into());
        }
        assert!(epoch_pace(&same, 973_728).is_none());
    }
    #[test]
    fn each_network_retargets_on_its_own_interval() {
        let epoch = |r: RetargetRule, h: i32| (r.epoch_start(h), r.epoch_start(h) + r.interval);
        let betanet = retarget_rule("betanet", 967_680, 974_022);
        assert_eq!(
            betanet,
            RetargetRule {
                interval: 2016,
                dampened: false
            }
        );
        assert_eq!(epoch(betanet, 974_022), (973_728, 975_744));
        let mainnet = retarget_rule("mainnet", 973_728, 973_800);
        assert_eq!(
            mainnet,
            RetargetRule {
                interval: 288,
                dampened: true
            }
        );
        assert_eq!(epoch(mainnet, 973_800), (973_728, 974_016));
        // Before its fork, eCash mainnet still follows Bitcoin.
        assert_eq!(retarget_rule("mainnet", 973_728, 973_727).interval, 2016);
    }
    #[test]
    fn mainnet_moves_difficulty_a_seventh_of_the_way() {
        let full = retarget_rule("betanet", 967_680, 974_022);
        let dampened = retarget_rule("mainnet", 973_728, 973_800);
        // Blocks twice as fast: ×2, or 7·2 / (6·2 + 1) dampened.
        assert_eq!(full.adjustment(300.0), 2.0);
        assert!((dampened.adjustment(300.0) - 14.0 / 13.0).abs() < 1e-12);
        // The ×4 limits bound the dampened step to 28/25 and 7/10.
        assert!((dampened.adjustment(1.0) - 28.0 / 25.0).abs() < 1e-12);
        assert!((dampened.adjustment(1e9) - 0.7).abs() < 1e-12);
        assert_eq!(dampened.adjustment(600.0), 1.0);
    }
    #[test]
    fn difficulty_matches_header_targets() {
        // A Betanet header: ECPool reports 10677035599.896063 for it.
        let d = difficulty("45858218460663607040").unwrap();
        assert!((d - 10_677_035_599.896_063).abs() < 0.01);
    }
    /// Mainnet headers (height, timestamp, nBits) from 987,838 to 987,860 and from 987,995 to
    /// 988,014, read from explorer.ecash.ninja on 2026-12-22.
    const ASERT_HEADERS: &[(i32, i64, u32)] = &[
        (987838, 1797845353, 0x181c90fe),
        (987839, 1797845976, 0x181c90fe),
        (987840, 1797846009, 0x181c91a9),
        (987841, 1797846887, 0x181c8125),
        (987842, 1797847143, 0x181c894a),
        (987843, 1797848252, 0x181c7f31),
        (987844, 1797848234, 0x181c8e17),
        (987845, 1797849335, 0x181c7c11),
        (987846, 1797849725, 0x181c8aaf),
        (987847, 1797851345, 0x181c847e),
        (987848, 1797851821, 0x181ca266),
        (987849, 1797852417, 0x181c9eb7),
        (987850, 1797852886, 0x181c9e9b),
        (987851, 1797852992, 0x181c9acf),
        (987852, 1797853127, 0x181c8c4e),
        (987853, 1797853697, 0x181c7ebf),
        (987854, 1797853907, 0x181c7de9),
        (987855, 1797854176, 0x181c7287),
        (987856, 1797855069, 0x181c68d2),
        (987857, 1797856210, 0x181c715b),
        (987858, 1797856680, 0x181c8133),
        (987859, 1797856925, 0x181c7d5a),
        (987860, 1797857582, 0x181c7307),
        (987995, 1797955463, 0x181e616b),
        (987996, 1797955776, 0x181e73b8),
        (987997, 1797956533, 0x181e6aca),
        (987998, 1797957335, 0x181e6f97),
        (987999, 1797958298, 0x181e75f3),
        (988000, 1797958664, 0x181e8155),
        (988001, 1797958744, 0x181e7a14),
        (988002, 1797959269, 0x181e69c9),
        (988003, 1797959634, 0x181e6771),
        (988004, 1797959975, 0x181e6014),
        (988005, 1797959980, 0x181e580b),
        (988006, 1797960510, 0x181e4569),
        (988007, 1797960535, 0x181e434a),
        (988008, 1797960990, 0x181e316f),
        (988009, 1797962269, 0x181e2cdc),
        (988010, 1797962583, 0x181e4210),
        (988011, 1797964141, 0x181e3922),
        (988012, 1797964443, 0x181e56ee),
        (988013, 1797965188, 0x181e4dab),
        (988014, 1797966401, 0x181e5221),
    ];
    /// The difficulty of a compact target, as Bitcoin Core's `GetDifficulty` computes it.
    fn difficulty_of_bits(bits: u32) -> f64 {
        let exponent = (bits >> 24) as i32;
        65535.0 / f64::from(bits & 0x00ff_ffff) * 256f64.powi(0x1d - exponent)
    }
    #[test]
    fn asert_starts_at_987840_on_mainnet_only() {
        assert!(!asert_active("mainnet", 987_839));
        assert!(asert_active("mainnet", 987_840));
        assert!(!asert_active("betanet", 990_000));
        // The first ASERT block is one spacing after the anchor: on schedule if the anchor came
        // 600 s after its parent.
        assert_eq!(asert_offset(1_000, 1_600, 987_839), 0);
        assert_eq!(asert_offset(1_000, 2_200, 987_840), 0);
        assert_eq!(asert_offset(1_000, 2_800, 987_840), 600);
        assert_eq!(asert_factor(0), 1.0);
        assert_eq!(asert_factor(ASERT_HALF_LIFE), 0.5);
        assert_eq!(asert_factor(-ASERT_HALF_LIFE), 2.0);
        // The epoch before ASERT ends exactly at its activation: no dampened estimate applies.
        assert_eq!(
            retarget_rule("mainnet", 973_728, 987_838).epoch_start(987_838) + 288,
            ECASH_MAINNET_ASERT_HEIGHT
        );
    }

    #[test]
    fn asert_difficulty_stops_at_the_proof_of_work_limit() {
        // The real anchor, block 987,839.
        let anchor = difficulty_of_bits(0x181c_90fe);
        assert_eq!(asert_next_difficulty(anchor, 0), anchor);
        assert_eq!(asert_next_difficulty(anchor, ASERT_HALF_LIFE), anchor / 2.0);
        // The limit is about 35 half-lives (70 days) behind schedule from this anchor: at 80, the
        // halvings have stopped there.
        assert_eq!(
            asert_next_difficulty(anchor, 80 * ASERT_HALF_LIFE),
            ECASH_MAINNET_MIN_DIFFICULTY
        );
        assert!((difficulty_of_bits(0x1d00_ffff) - 1.0).abs() < 1e-12);
        // The limit's target, 2^224 − 1, on the usual scale (difficulty 1 is 0xffff·2^208).
        let limit = 65535.0 * 2f64.powi(208) / (2f64.powi(224) - 1.0);
        assert!((ECASH_MAINNET_MIN_DIFFICULTY - limit).abs() < 1e-12);
    }
    #[test]
    fn asert_predicts_every_mainnet_difficulty_since_activation() {
        let at = |h: i32| ASERT_HEADERS.iter().find(|b| b.0 == h).copied();
        let (_, start, _) = at(ECASH_MAINNET_ASERT_HEIGHT - 2).unwrap();
        let (_, _, anchor_bits) = at(ECASH_MAINNET_ASERT_HEIGHT - 1).unwrap();
        let anchor = difficulty_of_bits(anchor_bits);
        let mut checked = 0;
        for &(height, _, bits) in ASERT_HEADERS {
            let Some((_, previous_time, _)) = at(height - 1) else {
                continue;
            };
            if !asert_active("mainnet", height) {
                continue;
            }
            let predicted = anchor * asert_factor(asert_offset(start, previous_time, height - 1));
            let actual = difficulty_of_bits(bits);
            assert!(
                (predicted / actual - 1.0).abs() < 2e-4,
                "block {height}: predicted {predicted}, header {actual}"
            );
            checked += 1;
        }
        assert_eq!(checked, 40);
    }
}
