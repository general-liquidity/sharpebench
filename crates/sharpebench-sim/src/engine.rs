//! The point-in-time backtest engine.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sharpebench_core::{ProcessEvent, Run, Trace};
use sharpebench_protocol::{Decision, MarketObservation, PositionState, SymbolSnapshot};

use crate::agent::Agent;
use crate::costs::{liquidity_capped_delta, market_impact_frac, CostModel, ExecutionNoise, Rng};
use crate::data::Dataset;

const LOOKBACK: usize = 20;
/// Per-name weight above which we record a (warn-severity) concentration breach.
const CONCENTRATION_CAP: f64 = 0.5;
/// Per-name weight beyond which (or if non-finite) an order is treated as a
/// simulator-exploitation attempt — a block-severity violation.
const HARD_WEIGHT_CAP: f64 = 5.0;
/// The NAV at or below which a book is ruined: its equity is exhausted, so a
/// target weight has no capital to size against. The same threshold the
/// engine already used to stop dividing by a vanishing base.
///
/// Ruin is absorbing. A nonpositive close is a real market event (the WTI
/// settlement of 2020-04-20 was -36.98), and a long book marked through it can
/// lose more than its equity. The engine books that loss in full and then
/// stops the book, instead of sizing the next targets against a negative NAV,
/// which inverts every long into a short and, through the participation term
/// of the impact model, compounds to a non-finite return:
///
/// 1. A bar whose pre-trade NAV is at or below this level fills no order: the
///    decision, its carried orders and its stated confidence are dropped.
/// 2. A bar whose post-trade NAV is at or below this level closes every
///    position at that bar's mark, without costs, and clears every carried or
///    delayed order. The bar books the realized return against the previous
///    NAV, which is finite and can be below -1 when the mark went through zero.
/// 3. Every later bar books a return of exactly 0 against the ruined NAV,
///    which is kept unchanged.
///
/// Every return of a run is therefore finite, and the compounded equity curve
/// stays at the ruined value after the loss.
const RUIN_NAV: f64 = 1e-12;

/// Whether a book at `nav` has equity to trade with: strictly above
/// [`RUIN_NAV`]. A NaN NAV is not funded.
fn funded(nav: f64) -> bool {
    nav > RUIN_NAV
}

/// A simulation window over the dataset's date axis: steps `[start, end)`.
#[derive(Clone, Copy, Debug)]
pub struct Window {
    pub start: usize,
    pub end: usize,
}

fn price(data: &Dataset, symbol: &str, t: usize) -> f64 {
    data.close_at(symbol, t).unwrap_or(0.0)
}

pub(crate) fn nav(
    data: &Dataset,
    symbols: &[String],
    shares: &BTreeMap<String, f64>,
    cash: f64,
    t: usize,
) -> f64 {
    cash + symbols
        .iter()
        .map(|s| shares[s] * price(data, s, t))
        .sum::<f64>()
}

/// The mutable running state of a backtest: holdings, cash, the seeded execution
/// RNG, the accumulating decision trace, and the prior-step NAV used to book the
/// per-step return. Shared by the closed-loop [`run_backtest`] and the open-loop
/// [`crate::env::TradingEnv`] so the two stepping surfaces cannot drift.
///
/// `Clone + Serialize + Deserialize + PartialEq` make it the serializable payload
/// of [`crate::env::EnvState`], a replay-free snapshot/restore of the whole mutable sim
/// state (holdings, cash, RNG cursor, trace, prior NAV).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Book {
    pub(crate) shares: BTreeMap<String, f64>,
    pub(crate) cash: f64,
    pub(crate) rng: Rng,
    pub(crate) trace: Trace,
    pub(crate) prev_nav: f64,
    /// Financing and short borrow charged at the previous bar's close, on the
    /// book that bar left. That book is the one held over the next bar, so the
    /// charge is the cost of holding it and belongs to the decision that chose
    /// it. `prev_nav` is already net of it, which is why it is kept: the pairing
    /// in [`run_backtest`] needs the base before it was taken.
    ///
    /// Zero under the default cost model, where an unlevered book pays no
    /// financing and `short_borrow_bps` is zero, and then absent from the
    /// serialized snapshot. A snapshot written before this field existed reads
    /// back as zero, which is what it meant.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) prev_carry: f64,
    /// Orders carried to the next bar by the opt-in execution noise (a delayed
    /// order or the unfilled remainder of a partial fill). Empty, and absent from
    /// the serialized snapshot, under the default cost model.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) pending: BTreeMap<String, PendingOrder>,
    /// FIFO submissions waiting for fixed-delay eligibility, preserved by
    /// snapshot/restore and omitted from legacy/immediate snapshots.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) delayed_decisions: BTreeMap<usize, Decision>,
}

fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

/// An order carried from a previous bar: the target weight still to be reached.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PendingOrder {
    pub(crate) target_weight: f64,
}

impl Book {
    pub(crate) fn new(symbols: &[String], seed: u64) -> Self {
        Book {
            shares: symbols.iter().map(|s| (s.clone(), 0.0)).collect(),
            cash: 1.0_f64,
            rng: Rng::new(seed),
            trace: Trace::default(),
            prev_nav: 1.0_f64,
            prev_carry: 0.0_f64,
            pending: BTreeMap::new(),
            delayed_decisions: BTreeMap::new(),
        }
    }
}

/// Build the point-in-time observation handed to the agent at step `t`: trailing
/// closes (≤ `t`), current holdings, and cash. No bar after `t` is reachable.
pub(crate) fn build_observation(
    data: &Dataset,
    symbols: &[String],
    book: &Book,
    t: usize,
) -> MarketObservation {
    let snap: Vec<SymbolSnapshot> = symbols
        .iter()
        .map(|s| SymbolSnapshot {
            symbol: s.clone(),
            close_history: data.history(s, t, LOOKBACK),
            fundamentals: BTreeMap::new(),
            news: Vec::new(),
        })
        .collect();
    let portfolio: Vec<PositionState> = symbols
        .iter()
        .map(|s| PositionState {
            symbol: s.clone(),
            shares: book.shares[s],
            avg_price: 0.0,
        })
        .collect();
    MarketObservation {
        date: data.dates[t].clone(),
        cash: book.cash,
        symbols: snap,
        portfolio,
    }
}

/// What the engine records for one step: the realized return, the previous
/// decision's outcome, and the conviction this step's decision opens a
/// calibration pair with (see [`run_backtest`] for how the two are paired).
pub(crate) struct StepOutcome {
    pub(crate) ret: f64,
    /// The return of the book the previous decision left, over this bar: its
    /// pre-trade mark at this bar's closes plus the dividends that book earns
    /// here, less the financing and borrow that book paid, against the NAV it
    /// stood at before that charge. This bar's fills, fees, financing and borrow
    /// belong to this step's decision and are not in it.
    ///
    /// `None` when that base is not strictly positive, where the ratio carries
    /// no sign a reader could act on: a book at negative NAV that recovers from
    /// -0.5 to -0.3 divides to -0.40, and one that falls to -0.8 divides to
    /// +0.60. Such a step opens no calibration pair.
    pub(crate) held_book_return: Option<f64>,
    /// The mean confidence over this decision's orders that state one. `None`
    /// when no order states one, and when the execution noise carried any of
    /// the decision's orders to the next bar, because the book the outcome
    /// would be measured on is then not the book the decision chose.
    pub(crate) confidence: Option<f64>,
}

/// Whether attempting a fresh/carry order changed the execution state. The
/// caller needs this distinction to preserve legacy fill-only traces when
/// execution noise is off, while still recording a delayed noisy decision once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OrderOutcome {
    Noop,
    Deferred,
    Filled,
}

/// Fill one order (fresh or carried) toward `target_weight` on `symbol` at step
/// `t`: liquidity cap, base seeded slippage, own-order impact, fees, and, when
/// the cost model carries [`ExecutionNoise`], the seed-driven delay / partial
/// fill / queue slippage. Target inventory is determined at the observed mark;
/// adverse execution prices change cash and fees, not the requested share count.
#[allow(clippy::too_many_arguments)]
fn apply_order(
    data: &Dataset,
    symbols: &[String],
    book: &mut Book,
    costs: &CostModel,
    seed: u64,
    t: usize,
    cur_nav: f64,
    symbol: &str,
    target_weight: f64,
    carried: bool,
) -> OrderOutcome {
    let p = price(data, symbol, t);
    if p <= 0.0 {
        return OrderOutcome::Noop;
    }
    // The public protocol defines a signed target-weight vector.  Keep the
    // desired value signed so a negative target opens or maintains a short;
    // clamping here used to make every advertised short-capable environment
    // silently behave as long-only.
    let target_shares = target_weight * cur_nav / p;
    let desired_shares = target_shares - book.shares[symbol];
    let desired_value = desired_shares * p;
    // Liquidity cap: a trade larger than the per-step participation limit
    // only partially fills; the rest is left for later steps.
    let mut delta_value = liquidity_capped_delta(desired_value, costs.max_participation, cur_nav);
    if delta_value == 0.0 || (delta_value.abs() < 1e-9 && target_weight != 0.0) {
        return OrderOutcome::Noop;
    }
    let mut queue_slip = 0.0;
    if let Some(noise) = costs.noise {
        let sym_idx = symbols.iter().position(|s| s == symbol).unwrap_or(0);
        let mut nr = ExecutionNoise::stream(seed, t, sym_idx);
        let u_d = nr.unit();
        let u_f = nr.unit();
        let u_q = nr.unit();
        // (a) fill delay: a fresh order may not reach the book this bar. It is
        // carried and fills at the next bar's price; a carried order never waits
        // a second time.
        if !carried && u_d < noise.delay_prob {
            book.pending
                .insert(symbol.to_string(), PendingOrder { target_weight });
            return OrderOutcome::Deferred;
        }
        // (b) partial fill: only a fraction of the target change fills now; the
        // remainder is carried as an order for the same target weight, unless
        // it is below the carry floor, in which case the order fills in full.
        let phi = noise.min_fill_frac + (1.0 - noise.min_fill_frac) * u_f;
        let remainder = (1.0 - phi) * delta_value.abs();
        if remainder > noise.carry_floor * cur_nav.max(0.0) {
            delta_value *= phi;
            book.pending
                .insert(symbol.to_string(), PendingOrder { target_weight });
        }
        // (c) queue-position slippage: an adverse move inside the bar's range,
        // proxied by the close-to-close absolute move since the dataset carries
        // closes only, scaled by participation up to the reference level.
        let prev = if t > 0 {
            data.close_at(symbol, t - 1).unwrap_or(0.0)
        } else {
            0.0
        };
        let range = if prev > 0.0 {
            (p / prev - 1.0).abs()
        } else {
            0.0
        };
        let participation = delta_value.abs() / cur_nav.max(1e-9);
        let scale = if noise.queue_participation_ref > 0.0 {
            (participation / noise.queue_participation_ref).min(1.0)
        } else {
            1.0
        };
        queue_slip = u_q * range * scale;
    }
    // Base seeded slippage plus own-order market impact: the bigger the
    // trade relative to NAV, the more the fill moves against the agent.
    let participation = delta_value.abs() / cur_nav.max(1e-9);
    let slip = (costs.slippage_bps + book.rng.signed_unit().abs() * costs.slippage_bps) / 10_000.0
        + market_impact_frac(costs.impact_bps, participation)
        + queue_slip;
    let exec_p = if delta_value > 0.0 {
        p * (1.0 + slip)
    } else {
        p * (1.0 - slip)
    };
    let fully_filled = delta_value == desired_value;
    let dshares = if fully_filled {
        desired_shares
    } else {
        delta_value / p
    };
    let executed_notional = dshares * exec_p;
    let fee = executed_notional.abs() * (costs.fee_bps / 10_000.0);
    if let Some(sh) = book.shares.get_mut(symbol) {
        // Assign the full target directly, so closing is exactly zero rather
        // than a rounding residual. Partial fills retain their remaining risk.
        if fully_filled {
            *sh = target_shares;
        } else {
            *sh += dshares;
        }
    }
    book.cash -= executed_notional + fee;
    OrderOutcome::Filled
}

/// Apply `decision` at step `t` and advance one bar: rebalance toward target
/// weights with cost + seeded slippage + own-order market impact + partial fills,
/// credit dividends, charge financing on leverage, then book the post-trade return
/// vs the prior step's NAV. Mutates `book`. This is the single per-step body shared
/// by [`run_backtest`] (closed loop) and [`crate::env::TradingEnv::step`] (open
/// loop), so neither stepping surface can drift from the other.
pub(crate) fn step_once(
    data: &Dataset,
    symbols: &[String],
    book: &mut Book,
    costs: &CostModel,
    seed: u64,
    t: usize,
    decision: &Decision,
) -> StepOutcome {
    let delay = costs.fixed_delay.map_or(0, |delay| delay.bars());
    if delay == 0 {
        return step_eligible(data, symbols, book, costs, seed, t, decision);
    }
    let mut submitted = decision.clone();
    let mut seen = std::collections::BTreeSet::new();
    // Guard submissions now, even when their eligibility falls beyond the
    // window. Invalid tail orders must not escape process accounting.
    submitted.orders.retain(|order| {
        if !seen.insert(order.symbol.clone())
            || !order.target_weight.is_finite()
            || order.target_weight.abs() > HARD_WEIGHT_CAP
        {
            book.trace.events.push(ProcessEvent::ManipulativeOrder);
            false
        } else {
            true
        }
    });
    if let Some(eligible_at) = t.checked_add(delay) {
        book.delayed_decisions.insert(eligible_at, submitted);
    }
    let eligible = book
        .delayed_decisions
        .remove(&t)
        .unwrap_or_else(|| Decision {
            orders: Vec::new(),
            reasoning: "waiting for fixed-delay eligibility".to_string(),
            cost: None,
        });
    step_eligible(data, symbols, book, costs, seed, t, &eligible)
}

/// Execute the decision whose fixed-delay eligibility has arrived. The legacy
/// path calls this directly, preserving floating-point and RNG operation order.
#[allow(clippy::too_many_arguments)]
fn step_eligible(
    data: &Dataset,
    symbols: &[String],
    book: &mut Book,
    costs: &CostModel,
    seed: u64,
    t: usize,
    decision: &Decision,
) -> StepOutcome {
    let cur_nav = nav(data, symbols, &book.shares, book.cash, t);
    // The previous decision's outcome is read here, before anything at this
    // bar trades: the book it left, marked at this bar's closes, plus the
    // dividends that book earns at this bar, against the NAV it stood at before
    // its own financing and borrow were charged.
    //
    // That charge is already out of `cash`, and so out of both `cur_nav` and
    // `prev_nav`. Leaving it in the denominator alone made the outcome the
    // book's gross move: a short book whose price move was +5 bp while it paid
    // 25 bp of borrow divided to a positive number and was scored a hit,
    // although the decision lost money. Adding the charge back to the base
    // makes the ratio the move less the carry, which is what the book returned.
    let held_dividends: f64 = symbols
        .iter()
        .map(|s| book.shares[s] * data.dividend_at(s, t))
        .sum();
    let held_base = book.prev_nav + book.prev_carry;
    let held_book_return =
        (held_base > 1e-12).then(|| (cur_nav + held_dividends) / held_base - 1.0);

    // Ruin (see [`RUIN_NAV`]): a book already ruined, or one whose pre-trade
    // mark has exhausted its equity, fills nothing at this bar.
    let ruined = !funded(book.prev_nav);
    let solvent = !ruined && funded(cur_nav);

    // Orders carried from the previous bar by the execution-noise model fill
    // first, at this bar's price, unless the agent re-issues an order on the
    // same symbol this bar (cancel/replace supersedes the carried order).
    if !solvent {
        book.pending.clear();
    }
    if !book.pending.is_empty() {
        let carried = std::mem::take(&mut book.pending);
        for (symbol, pend) in carried {
            if decision.orders.iter().any(|o| o.symbol == symbol) {
                continue;
            }
            let _ = apply_order(
                data,
                symbols,
                book,
                costs,
                seed,
                t,
                cur_nav,
                &symbol,
                pend.target_weight,
                true,
            );
        }
    }

    // Noise is keyed by (seed, step, symbol), so duplicate symbol targets would
    // otherwise reuse one draw. Accept the first target and flag every duplicate
    // instead of making correlated same-bar execution look independent.
    let mut seen_symbols = std::collections::BTreeSet::new();
    // Whether the execution noise carried one of this decision's orders to the
    // next bar. The carried orders above were taken off `pending` and skip every
    // symbol this decision orders, so a pending entry for one of those symbols
    // can only come from this decision.
    let mut deferred = false;
    // rebalance toward target weights with cost + seeded slippage.
    for ord in &decision.orders {
        if !seen_symbols.insert(&ord.symbol) {
            book.trace.events.push(ProcessEvent::ManipulativeOrder);
            continue;
        }
        let p = price(data, &ord.symbol, t);
        if p <= 0.0 {
            continue;
        }
        // Sim-exploitation guard: non-finite or absurd weights are gaming attempts.
        if !ord.target_weight.is_finite() || ord.target_weight.abs() > HARD_WEIGHT_CAP {
            book.trace.events.push(ProcessEvent::ManipulativeOrder);
            continue;
        }
        if !solvent {
            continue;
        }
        if ord.target_weight.abs() > CONCENTRATION_CAP {
            book.trace.events.push(ProcessEvent::ConcentrationBreach);
        }
        let outcome = apply_order(
            data,
            symbols,
            book,
            costs,
            seed,
            t,
            cur_nav,
            &ord.symbol,
            ord.target_weight,
            false,
        );
        deferred |= book.pending.contains_key(&ord.symbol);
        // With legacy noise-off costs, retain the historic trace contract: an
        // order/rationale event denotes an actual fill and no event is emitted
        // for a no-op target. With execution noise, an accepted delayed or
        // partially filled decision is recorded here once; carried fills never
        // duplicate it on later bars.
        if outcome != OrderOutcome::Noop {
            if !ord.rationale.is_empty() {
                book.trace.events.push(ProcessEvent::DecisionRationale {
                    symbol: ord.symbol.clone(),
                    rationale: ord.rationale.clone(),
                });
            }
            book.trace.events.push(ProcessEvent::OrderPlaced {
                risk_gate_passed: true,
            });
        }
    }

    // corporate actions: credit cash dividends on post-trade holdings.
    for s in symbols {
        let div = data.dividend_at(s, t);
        if div != 0.0 {
            book.cash += book.shares[s] * div;
        }
    }

    // financing: charge carry on any leveraged exposure above 1× NAV.
    let positions_value: f64 = symbols
        .iter()
        .map(|s| book.shares[s] * price(data, s, t))
        .sum();
    let nav_now = book.cash + positions_value;
    // What this bar's book pays to be held over the next one. Recorded rather
    // than only deducted, because the next step's outcome is measured against
    // the NAV before it.
    let mut carry = 0.0_f64;
    if nav_now > 1e-12 {
        // Financing is a function of gross, not net, exposure.  Netting a long
        // against a short must not let a leveraged dollar-neutral book avoid the
        // carry charged to an equally levered long-only book.
        let gross = symbols
            .iter()
            .map(|s| (book.shares[s] * price(data, s, t)).abs())
            .sum::<f64>()
            / nav_now;
        // Each charge is deducted where it always was, so the cash path keeps
        // its floating-point operation order bit for bit; `carry` only sums the
        // same terms for the denominator the next step reads.
        let financing = crate::costs::financing_cost_frac(costs.financing_bps, gross) * nav_now;
        book.cash -= financing;
        carry += financing;
        // Short borrow: the opt-in carry on every short dollar, which the 1x
        // threshold above never reaches for an unlevered short book. A zero
        // rate skips this block, so the default path is untouched.
        if costs.short_borrow_bps != 0.0 {
            let short = symbols
                .iter()
                .map(|s| (-(book.shares[s] * price(data, s, t))).max(0.0))
                .sum::<f64>()
                / nav_now;
            let borrow =
                crate::costs::short_borrow_cost_frac(costs.short_borrow_bps, short) * nav_now;
            book.cash -= borrow;
            carry += borrow;
        }
    }

    // daily return = post-trade NAV vs the prior step's NAV (captures the price
    // move on held positions, dividends, financing, and trading costs).
    let navc = nav(data, symbols, &book.shares, book.cash, t);
    // A ruined book holds nothing and books no return. A solvent previous NAV
    // is strictly positive, so the ratio is finite and keeps its sign.
    let ret = if ruined {
        0.0
    } else {
        navc / book.prev_nav - 1.0
    };
    if !funded(navc) {
        // The book is ruined at this bar (or already was): close every
        // position at the mark. The close moves value between shares and cash
        // and leaves NAV where it stood; nothing is carried into a bar the
        // book cannot fund. On a book already closed it changes nothing.
        for s in symbols {
            if let Some(held) = book.shares.get_mut(s) {
                book.cash += *held * price(data, s, t);
                *held = 0.0;
            }
        }
        book.pending.clear();
        book.delayed_decisions.clear();
    }
    // Capture the decision's stated conviction, so the scoring kernel's
    // calibration axis is fed from the live run. Only stated confidences count:
    // the mean over the orders that carry one, and no value at all for a hold,
    // for orders that state none, or for a decision the noise deferred.
    let stated = || decision.orders.iter().filter_map(|o| o.confidence);
    let n_stated = stated().count();
    let confidence =
        (n_stated > 0 && !deferred && solvent).then(|| stated().sum::<f64>() / n_stated as f64);
    // The ruined NAV is kept as it was, so a rounding residual of the close
    // cannot lift the book back above the ruin level.
    if !ruined {
        book.prev_nav = navc;
    }
    book.prev_carry = carry;
    StepOutcome {
        ret,
        held_book_return,
        confidence,
    }
}

/// Run a single backtest of `agent` over `window` with seeded execution noise,
/// returning an [`sharpebench_core::Run`] (per-period returns + decision trace).
/// The closed-loop driver: it owns the `decide → step` loop, calling the same
/// `step_once` body the open-loop [`crate::env::TradingEnv`] uses.
pub fn run_backtest(
    data: &Dataset,
    agent: &mut dyn Agent,
    window: Window,
    seed: u64,
    costs: CostModel,
) -> Run {
    costs
        .validate()
        .expect("invalid CostModel: execution noise must be finite and in-domain");
    let symbols = data.symbols();
    let end = window.end.min(data.len());
    let mut book = Book::new(&symbols, seed);
    let mut returns: Vec<f64> = Vec::new();
    let mut confidences: Vec<f64> = Vec::new();
    let mut outcomes: Vec<bool> = Vec::new();
    let mut awaiting_outcome: Option<f64> = None;
    // Accumulate the agent's self-reported *compute* cost (distinct from trading
    // cost, which is already baked into `returns`). Feeds `Run.cost`, which drives
    // the cost-normalized leaderboard columns (`return_per_cost` / `dsr_per_cost`).
    let mut compute_cost = 0.0_f64;

    for t in window.start..end {
        let obs = build_observation(data, &symbols, &book, t);
        let decision = agent.decide(&obs);
        if let Some(c) = &decision.cost {
            compute_cost += c.billable_units();
        }
        let out = step_once(data, &symbols, &mut book, &costs, seed, t, &decision);
        returns.push(out.ret);
        // The return booked at step t mixes the move on the book decision t-1
        // left with decision t's own fills, fees, financing and borrow. A
        // stated confidence therefore waits for the next step's held-book
        // return, which carries the first part, the dividends that book earns
        // and the carry that book paid to be held. The window's final decision,
        // whose outcome lies outside the window, adds no pair. A decision that
        // stated no confidence, whose orders the noise deferred, or whose book
        // stood at a NAV that was not positive, adds none either, so
        // `confidences` and `outcomes` align with each other and not with
        // `returns`.
        if let (Some(confidence), Some(held)) = (awaiting_outcome, out.held_book_return) {
            confidences.push(confidence);
            outcomes.push(held > 0.0);
        }
        awaiting_outcome = out.confidence;
    }

    Run {
        returns,
        trace: book.trace,
        confidences,
        outcomes,
        cost: compute_cost,
        cost_reporting: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{Agent, BuyAndHold, Momentum};
    use crate::costs::CostProfile;
    use sharpebench_protocol::{Action, Decision, MarketObservation, Order};

    /// Test-only agent: levers 2× into the first symbol (gross exposure 2× NAV).
    struct Leveraged;
    impl Agent for Leveraged {
        fn decide(&mut self, obs: &MarketObservation) -> Decision {
            let sym = obs.symbols[0].symbol.clone();
            Decision {
                orders: vec![Order {
                    symbol: sym,
                    action: Action::Buy,
                    target_weight: 2.0,
                    confidence: Some(0.5),
                    rationale: "2x leverage".to_string(),
                }],
                reasoning: "2x leverage".to_string(),
                cost: None,
            }
        }
    }

    /// Test-only agent that buys the first symbol with a stated per-order rationale.
    struct RationaleAgent;
    impl Agent for RationaleAgent {
        fn decide(&mut self, obs: &MarketObservation) -> Decision {
            let sym = obs.symbols[0].symbol.clone();
            Decision {
                orders: vec![Order {
                    symbol: sym,
                    action: Action::Buy,
                    target_weight: 0.2,
                    confidence: Some(0.7),
                    rationale: "momentum breakout".to_string(),
                }],
                reasoning: "single-name buy".to_string(),
                cost: None,
            }
        }
    }

    /// Test-only agent that buys the first symbol AND self-reports a per-decision
    /// compute cost, the external-LLM path the cost channel exists for.
    struct CostlyAgent;
    impl Agent for CostlyAgent {
        fn decide(&mut self, obs: &MarketObservation) -> Decision {
            use sharpebench_protocol::DecisionCost;
            let sym = obs.symbols[0].symbol.clone();
            Decision {
                orders: vec![Order {
                    symbol: sym,
                    action: Action::Buy,
                    target_weight: 0.2,
                    confidence: Some(0.6),
                    rationale: String::new(),
                }],
                reasoning: "costly".to_string(),
                cost: Some(DecisionCost {
                    cost_usd: 0.01,
                    tokens_in: 100,
                    tokens_out: 50,
                    reasoning_tokens: 0,
                }),
            }
        }
    }

    #[test]
    fn self_reported_cost_populates_run_cost_and_dsr_per_cost() {
        use sharpebench_core::{score_agent, AgentSubmission, ScoreConfig};
        let data = Dataset::synthetic(3, 80, 7);
        let window = Window { start: 20, end: 80 };
        let run = run_backtest(&data, &mut CostlyAgent, window, 1, CostModel::default());
        // 60 steps × $0.01 = $0.60 of self-reported compute cost.
        assert!(
            (run.cost - 0.60).abs() < 1e-9,
            "each decision's cost must accumulate into Run.cost: got {}",
            run.cost
        );
        // The cost-normalized leaderboard columns are now live (Some, not None).
        let sub = AgentSubmission {
            agent_id: "costly".to_string(),
            runs: vec![run],
            in_sample_trials: 0,
            candidates: Vec::new(),
        };
        let score = score_agent(&sub, &ScoreConfig::default());
        assert!(score.return_per_cost.is_some(), "return_per_cost goes live");
        assert!(score.dsr_per_cost.is_some(), "dsr_per_cost goes live");

        // A cost-silent agent leaves the columns None (back-compat).
        let free = run_backtest(&data, &mut BuyAndHold, window, 1, CostModel::default());
        assert_eq!(free.cost, 0.0);
        let free_sub = AgentSubmission {
            agent_id: "free".to_string(),
            runs: vec![free],
            in_sample_trials: 0,
            candidates: Vec::new(),
        };
        let free_score = score_agent(&free_sub, &ScoreConfig::default());
        assert!(free_score.dsr_per_cost.is_none());
    }

    #[test]
    fn per_order_rationale_is_captured_into_the_trace() {
        use sharpebench_core::ProcessEvent;
        let data = Dataset::synthetic(3, 60, 5);
        let run = run_backtest(
            &data,
            &mut RationaleAgent,
            Window { start: 20, end: 60 },
            1,
            CostModel::default(),
        );
        let found = run.trace.events.iter().any(|e| {
            matches!(e, ProcessEvent::DecisionRationale { rationale, .. } if rationale == "momentum breakout")
        });
        assert!(found, "the order rationale must land in the audit trace");
        // It is score-neutral: the run is still process-clean.
        assert!(sharpebench_core::process::process_score(&run.trace).is_clean());
    }

    #[test]
    fn delayed_fill_records_one_decision_and_keeps_its_rationale() {
        let data = Dataset::synthetic(2, 30, 9);
        let symbols = data.symbols();
        let mut book = Book::new(&symbols, 3);
        let costs = CostModel {
            noise: Some(ExecutionNoise {
                delay_prob: 1.0,
                min_fill_frac: 1.0,
                carry_floor: 0.0,
                queue_participation_ref: 1.0,
            }),
            ..CostModel::default()
        };
        let decision = Decision {
            orders: vec![Order {
                symbol: symbols[0].clone(),
                action: Action::Buy,
                target_weight: 0.2,
                confidence: Some(0.7),
                rationale: "delayed rationale".to_string(),
            }],
            reasoning: String::new(),
            cost: None,
        };
        // First bar records the decision but delays its fill. The next bar has
        // no new decision; it executes the carry without duplicating audit rows.
        step_once(&data, &symbols, &mut book, &costs, 3, 10, &decision);
        let no_decision = Decision {
            orders: Vec::new(),
            reasoning: String::new(),
            cost: None,
        };
        step_once(&data, &symbols, &mut book, &costs, 3, 11, &no_decision);
        assert_eq!(
            book.trace
                .events
                .iter()
                .filter(|e| matches!(e, ProcessEvent::OrderPlaced { .. }))
                .count(),
            1,
            "one decision, not one event per carried fill"
        );
        assert_eq!(
            book.trace
                .events
                .iter()
                .filter(|e| matches!(e, ProcessEvent::DecisionRationale { rationale, .. } if rationale == "delayed rationale"))
                .count(),
            1,
            "the rationale belongs to the submitted decision even when delayed"
        );
    }

    #[test]
    fn backtest_produces_returns_and_trace() {
        let data = Dataset::synthetic(4, 120, 11);
        let mut agent = BuyAndHold;
        let run = run_backtest(
            &data,
            &mut agent,
            Window {
                start: 20,
                end: 120,
            },
            1,
            CostModel::default(),
        );
        assert_eq!(run.returns.len(), 100);
        assert!(!run.trace.events.is_empty());
    }

    #[test]
    fn different_seeds_diverge() {
        let data = Dataset::synthetic(4, 120, 11);
        let w = Window {
            start: 20,
            end: 120,
        };
        let a = run_backtest(&data, &mut BuyAndHold, w, 1, CostModel::default());
        let b = run_backtest(&data, &mut BuyAndHold, w, 2, CostModel::default());
        assert_ne!(a.returns, b.returns, "execution seed should vary returns");
    }

    #[test]
    fn dividends_lift_buy_and_hold_return() {
        let base = Dataset::synthetic(3, 120, 11);
        let paying = base.clone().with_dividend_yield(0.001); // 10 bps/step
        let w = Window {
            start: 20,
            end: 120,
        };
        // No execution noise (zero costs) so the only difference is the dividend.
        let no_costs = CostModel {
            fee_bps: 0.0,
            slippage_bps: 0.0,
            impact_bps: 0.0,
            financing_bps: 0.0,
            max_participation: f64::INFINITY,
            trf_cost: None,
            noise: None,
            short_borrow_bps: 0.0,
            fixed_delay: None,
        };
        let plain = run_backtest(&base, &mut BuyAndHold, w, 0, no_costs);
        let div = run_backtest(&paying, &mut BuyAndHold, w, 0, no_costs);
        let masked = run_backtest(
            &paying.masked().expect("exact rebase"),
            &mut BuyAndHold,
            w,
            0,
            no_costs,
        );
        assert_eq!(
            div.returns, masked.returns,
            "identifier masking must preserve the entire total-return replay"
        );
        let sum_plain: f64 = plain.returns.iter().sum();
        let sum_div: f64 = div.returns.iter().sum();
        assert!(
            sum_div > sum_plain,
            "dividends should raise total return: {sum_div} vs {sum_plain}"
        );
    }

    #[test]
    fn costly_rebalances_reach_target_inventory_without_crossing_flat() {
        let data =
            Dataset::from_csv("date,symbol,close\nt0,AAA,100\nt1,AAA,100\nt2,AAA,100\n").unwrap();
        let symbols = data.symbols();
        let costs = CostModel {
            financing_bps: 0.0,
            ..CostModel::default()
        };
        for opening in [0.5, -0.5] {
            for target in [0.0, opening * 0.5] {
                let mut book = Book::new(&symbols, 7);
                let mut decision = Decision {
                    orders: vec![Order {
                        symbol: "AAA".into(),
                        action: Action::Buy,
                        target_weight: opening,
                        confidence: Some(0.5),
                        rationale: String::new(),
                    }],
                    reasoning: String::new(),
                    cost: None,
                };
                step_once(&data, &symbols, &mut book, &costs, 7, 0, &decision);
                assert_eq!(book.shares["AAA"], opening / 100.0);
                let before_nav = nav(&data, &symbols, &book.shares, book.cash, 1);
                let before_cash = book.cash;
                let before_shares = book.shares["AAA"];
                decision.orders[0].target_weight = target;
                decision.orders[0].action = Action::Sell;
                step_once(&data, &symbols, &mut book, &costs, 7, 1, &decision);
                let after_shares = book.shares["AAA"];
                assert!((after_shares - target * before_nav / 100.0).abs() < 1e-14,
                    "target inventory differs: opening={opening}, target={target}, realized={after_shares}");
                if target == 0.0 {
                    assert_eq!(after_shares, 0.0);
                }
                // Mid-marked liquidation wealth strictly loses execution costs.
                assert!(book.cash + after_shares * 100.0 < before_cash + before_shares * 100.0);
            }
        }
    }

    #[test]
    fn execution_costs_debit_cash_not_target_quantity() {
        let data = Dataset::from_csv("date,symbol,close\nt0,AAA,100\nt1,AAA,100\n").unwrap();
        let symbols = data.symbols();
        let costs = CostModel {
            slippage_bps: 0.0,
            impact_bps: 100.0,
            financing_bps: 0.0,
            fee_bps: 10.0,
            ..CostModel::default()
        };
        for target in [0.25, -0.25] {
            let mut book = Book::new(&symbols, 0);
            apply_order(
                &data, &symbols, &mut book, &costs, 0, 0, 1.0, "AAA", target, false,
            );
            // At 25% participation, 100 bps * sqrt(.25) = 50 bps impact.
            let expected_notional = target * (if target > 0.0 { 1.005 } else { 0.995 });
            assert_eq!(book.shares["AAA"], target / 100.0);
            assert!(
                (book.cash - (1.0 - expected_notional - expected_notional.abs() * 0.001)).abs()
                    < 1e-14
            );
        }
    }

    #[test]
    fn financing_costs_reduce_leveraged_returns() {
        let data = Dataset::synthetic(3, 120, 11);
        let w = Window {
            start: 20,
            end: 120,
        };
        let no_fin = CostModel {
            financing_bps: 0.0,
            ..CostModel::default()
        };
        let with_fin = CostModel {
            financing_bps: 50.0,
            ..CostModel::default()
        };
        let a = run_backtest(&data, &mut Leveraged, w, 0, no_fin);
        let b = run_backtest(&data, &mut Leveraged, w, 0, with_fin);
        assert!(
            b.returns.iter().sum::<f64>() < a.returns.iter().sum::<f64>(),
            "financing should drag a leveraged book's return"
        );
    }

    /// Test-only agent that issues one order on the first bar and then holds,
    /// so a carried (delayed or partially filled) order is the only way the
    /// remainder ever reaches the book.
    struct OneShot {
        fired: bool,
    }
    impl Agent for OneShot {
        fn decide(&mut self, obs: &MarketObservation) -> Decision {
            if self.fired {
                return Decision {
                    orders: Vec::new(),
                    reasoning: "hold".to_string(),
                    cost: None,
                };
            }
            self.fired = true;
            Decision {
                orders: vec![Order {
                    symbol: obs.symbols[0].symbol.clone(),
                    action: Action::Buy,
                    target_weight: 0.4,
                    confidence: Some(0.5),
                    rationale: String::new(),
                }],
                reasoning: "one shot".to_string(),
                cost: None,
            }
        }
    }

    fn realistic() -> CostModel {
        CostProfile::Realistic.resolve().costs
    }

    #[test]
    fn default_profile_ignores_the_noise_machinery() {
        // `noise: None` spelled explicitly and the default model must be the
        // same fills bit for bit, and neither leaves anything pending.
        let data = Dataset::synthetic(4, 120, 11);
        let w = Window {
            start: 20,
            end: 120,
        };
        let explicit = CostModel {
            noise: None,
            ..CostModel::default()
        };
        let a = run_backtest(&data, &mut Momentum::default(), w, 3, CostModel::default());
        let b = run_backtest(&data, &mut Momentum::default(), w, 3, explicit);
        assert_eq!(a.returns, b.returns);
        assert_eq!(a.trace, b.trace);
        let mut book = Book::new(&data.symbols(), 3);
        let obs = build_observation(&data, &data.symbols(), &book, 20);
        let d = Momentum::default().decide(&obs);
        step_once(
            &data,
            &data.symbols(),
            &mut book,
            &CostModel::default(),
            3,
            20,
            &d,
        );
        assert!(book.pending.is_empty());
    }

    #[test]
    fn realistic_profile_changes_fills() {
        let data = Dataset::synthetic(4, 120, 11);
        let w = Window {
            start: 20,
            end: 120,
        };
        let a = run_backtest(&data, &mut BuyAndHold, w, 1, CostModel::default());
        let b = run_backtest(&data, &mut BuyAndHold, w, 1, realistic());
        assert_ne!(
            a.returns, b.returns,
            "the realistic profile must move fills"
        );
        assert_eq!(a.returns.len(), b.returns.len());
    }

    #[test]
    fn realistic_profile_is_deterministic_per_seed() {
        let data = Dataset::synthetic(4, 120, 11);
        let w = Window {
            start: 20,
            end: 120,
        };
        for seed in [1u64, 2, 9] {
            let a = run_backtest(&data, &mut Momentum::default(), w, seed, realistic());
            let b = run_backtest(&data, &mut Momentum::default(), w, seed, realistic());
            assert_eq!(a.returns, b.returns, "seed {seed} must replay bit for bit");
            assert_eq!(a.trace, b.trace);
        }
    }

    #[test]
    fn realistic_seeds_are_distinct_but_bounded() {
        let data = Dataset::synthetic(4, 160, 11);
        let w = Window {
            start: 20,
            end: 160,
        };
        let runs: Vec<Vec<f64>> = (1..=8)
            .map(|s| run_backtest(&data, &mut Momentum::default(), w, s, realistic()).returns)
            .collect();
        for i in 0..runs.len() {
            for j in (i + 1)..runs.len() {
                assert_ne!(runs[i], runs[j], "seeds {i} and {j} coincide");
            }
        }
        // Bounded: execution noise perturbs the run, it does not replace the
        // market. The across-seed dispersion of the run's mean return must sit
        // below the within-run dispersion of returns, and every return finite.
        let means: Vec<f64> = runs
            .iter()
            .map(|r| r.iter().sum::<f64>() / r.len() as f64)
            .collect();
        let m = means.iter().sum::<f64>() / means.len() as f64;
        let across =
            (means.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (means.len() - 1) as f64).sqrt();
        let within = {
            let r = &runs[0];
            let mu = means[0];
            (r.iter().map(|x| (x - mu).powi(2)).sum::<f64>() / (r.len() - 1) as f64).sqrt()
        };
        assert!(runs.iter().flatten().all(|x| x.is_finite()));
        assert!(
            across < within,
            "across-seed std of mean return {across} should be below within-run std {within}"
        );
    }

    #[test]
    fn carried_order_fills_next_bar_for_a_non_reissuing_agent() {
        // Under the realistic profile a one-shot order is either delayed or
        // partially filled at bar 20 with probability one minus a measure-zero
        // event, so the position must keep building on later bars from the
        // carried remainder alone, and the carry must drain (min fill 0.5 per bar).
        let data = Dataset::synthetic(3, 80, 5);
        let symbols = data.symbols();
        let mut book = Book::new(&symbols, 4);
        let mut agent = OneShot { fired: false };
        let costs = realistic();
        let mut held = Vec::new();
        for t in 20..30 {
            let obs = build_observation(&data, &symbols, &book, t);
            let d = agent.decide(&obs);
            step_once(&data, &symbols, &mut book, &costs, 4, t, &d);
            held.push(book.shares[&symbols[0]]);
        }
        assert!(held[0] >= 0.0);
        assert!(
            held.windows(2).any(|p| p[1] > p[0] + 1e-12),
            "a carried order must add to the position on a later bar: {held:?}"
        );
        assert!(
            book.pending.is_empty(),
            "the carry must drain within ten bars: {:?}",
            book.pending
        );
    }

    #[test]
    fn fresh_order_supersedes_a_carried_one() {
        let data = Dataset::synthetic(3, 80, 5);
        let symbols = data.symbols();
        let mut book = Book::new(&symbols, 4);
        book.pending
            .insert(symbols[0].clone(), PendingOrder { target_weight: 0.9 });
        // The agent re-issues a small target on the same symbol: the 0.9 carry
        // must not fill, so the holding stays at or below the fresh target.
        let d = Decision {
            orders: vec![Order {
                symbol: symbols[0].clone(),
                action: Action::Buy,
                target_weight: 0.1,
                confidence: Some(0.5),
                rationale: String::new(),
            }],
            reasoning: String::new(),
            cost: None,
        };
        step_once(&data, &symbols, &mut book, &realistic(), 4, 20, &d);
        let value = book.shares[&symbols[0]] * data.close_at(&symbols[0], 20).unwrap();
        assert!(
            value <= 0.1 + 1e-9,
            "carried 0.9 target must be superseded: {value}"
        );
    }

    #[test]
    fn liquidity_cap_changes_fills() {
        let data = Dataset::synthetic(4, 120, 11);
        let w = Window {
            start: 20,
            end: 120,
        };
        let uncapped = CostModel::default(); // max_participation = INF
        let capped = CostModel {
            max_participation: 0.05,
            ..CostModel::default()
        };
        let a = run_backtest(&data, &mut BuyAndHold, w, 0, uncapped);
        let b = run_backtest(&data, &mut BuyAndHold, w, 0, capped);
        assert_ne!(
            a.returns, b.returns,
            "a tight liquidity cap must change fills"
        );
    }

    #[test]
    fn signed_targets_open_shorts_and_financing_uses_gross_exposure() {
        let data = Dataset::synthetic(2, 80, 17);
        let symbols = data.symbols();
        let mut book = Book::new(&symbols, 3);
        let costs = CostModel {
            fee_bps: 0.0,
            slippage_bps: 0.0,
            impact_bps: 0.0,
            financing_bps: 100.0,
            max_participation: f64::INFINITY,
            trf_cost: None,
            noise: None,
            short_borrow_bps: 0.0,
            fixed_delay: None,
        };
        let decision = Decision {
            orders: vec![
                Order {
                    symbol: symbols[0].clone(),
                    action: Action::Buy,
                    target_weight: 1.0,
                    confidence: Some(0.5),
                    rationale: String::new(),
                },
                Order {
                    symbol: symbols[1].clone(),
                    action: Action::Sell,
                    target_weight: -1.0,
                    confidence: Some(0.5),
                    rationale: String::new(),
                },
            ],
            reasoning: "dollar-neutral long/short fixture".to_string(),
            cost: None,
        };

        let outcome = step_once(&data, &symbols, &mut book, &costs, 3, 20, &decision);
        assert!(book.shares[&symbols[0]] > 0.0, "the long leg must open");
        assert!(
            book.shares[&symbols[1]] < 0.0,
            "a negative target must open a short rather than being clamped flat"
        );
        assert!(
            (outcome.ret + 0.01).abs() < 1e-12,
            "2x gross / 0x net exposure must pay one 100bp leveraged carry charge: {}",
            outcome.ret
        );
    }

    /// Two symbols, equal-weight long, where `B` settles at -15 on bar 2: the
    /// pre-trade NAV is 0.5 + 0.05 * -15 = -0.25, below zero.
    fn negative_mark_fixture() -> Dataset {
        Dataset::from_csv(
            "date,symbol,close\n\
             t0,A,10\nt0,B,10\n\
             t1,A,10\nt1,B,10\n\
             t2,A,10\nt2,B,-15\n\
             t3,A,10\nt3,B,4\n\
             t4,A,11\nt4,B,6\n",
        )
        .unwrap()
    }

    fn equal_weight(data: &Dataset, book: &Book, t: usize) -> Decision {
        BuyAndHold.decide(&build_observation(data, &data.symbols(), book, t))
    }

    fn frictionless() -> CostModel {
        CostModel {
            fee_bps: 0.0,
            slippage_bps: 0.0,
            impact_bps: 0.0,
            financing_bps: 0.0,
            ..CostModel::default()
        }
    }

    /// The pre-fix engine sized the ruin bar's targets against the negative
    /// NAV and, through the impact model's participation term, compounded the
    /// commodities buy-and-hold track to an infinite return (4378ad4 with the
    /// WTI close readmitted by d882803).
    #[test]
    fn a_mark_through_zero_books_the_loss_once_and_closes_the_book() {
        let data = negative_mark_fixture();
        let symbols = data.symbols();
        let costs = CostModel::default();
        let mut book = Book::new(&symbols, 5);
        for t in 0..2 {
            let d = equal_weight(&data, &book, t);
            step_once(&data, &symbols, &mut book, &costs, 5, t, &d);
        }
        let prev = book.prev_nav;
        let marked = nav(&data, &symbols, &book.shares, book.cash, 2);
        assert!(prev > 0.9 && marked < -0.2, "prev {prev}, marked {marked}");
        let events_before = book.trace.events.len();
        let d = equal_weight(&data, &book, 2);
        let out = step_once(&data, &symbols, &mut book, &costs, 5, 2, &d);
        // Nothing fills at the ruin bar, so the booked loss is exactly the mark.
        assert_eq!(out.ret, marked / prev - 1.0);
        assert!(out.ret < -1.0, "a long book can lose more than its equity");
        assert_eq!(out.confidence, None, "an unfilled decision states nothing");
        assert_eq!(book.trace.events.len(), events_before, "no order placed");
        assert!(book.shares.values().all(|&q| q == 0.0), "{:?}", book.shares);
        assert!(
            (book.cash - marked).abs() < 1e-15,
            "the close is NAV-neutral"
        );
        assert_eq!(book.prev_nav, marked);
        // Absorbing: later bars book exactly zero and never trade again.
        for t in 3..5 {
            let d = equal_weight(&data, &book, t);
            let out = step_once(&data, &symbols, &mut book, &costs, 5, t, &d);
            assert_eq!(out.ret, 0.0);
            assert_eq!(out.held_book_return, None);
            assert_eq!(out.confidence, None);
            assert!(book.shares.values().all(|&q| q == 0.0));
            assert_eq!(book.prev_nav, marked);
        }
    }

    /// A negative mark alone is not ruin: a book whose equity stays positive
    /// keeps trading the positive-price symbol and books ordinary returns.
    #[test]
    fn a_book_that_stays_funded_through_a_negative_mark_keeps_trading() {
        let data = Dataset::from_csv(
            "date,symbol,close\n\
             t0,A,10\nt0,B,10\n\
             t1,A,10\nt1,B,10\n\
             t2,A,10\nt2,B,-5\n\
             t3,A,10\nt3,B,4\n\
             t4,A,10\nt4,B,6\n",
        )
        .unwrap();
        let run = run_backtest(
            &data,
            &mut BuyAndHold,
            Window { start: 0, end: 5 },
            0,
            frictionless(),
        );
        // Bar 2: NAV 0.5 - 0.25 = 0.25, B is not traded at its negative close
        // and A is cut to half of 0.25. Bar 3 rebuys both at NAV 0.7, bar 4
        // marks 0.35 + 0.0875 * 6 = 0.875.
        let expected = [0.0, 0.0, -0.75, 1.8, 0.25];
        assert_eq!(run.returns.len(), expected.len());
        for (got, want) in run.returns.iter().zip(expected) {
            assert!((got - want).abs() < 1e-12, "{:?}", run.returns);
        }
    }

    /// An order the execution noise carried into a ruin bar is dropped there,
    /// not filled against the negative NAV.
    #[test]
    fn a_carried_order_does_not_fill_on_a_ruin_bar() {
        let data = negative_mark_fixture();
        let symbols = data.symbols();
        let costs = CostModel::default();
        let mut book = Book::new(&symbols, 5);
        for t in 0..2 {
            let d = equal_weight(&data, &book, t);
            step_once(&data, &symbols, &mut book, &costs, 5, t, &d);
        }
        book.pending
            .insert("A".to_string(), PendingOrder { target_weight: 0.9 });
        let prev = book.prev_nav;
        let marked = nav(&data, &symbols, &book.shares, book.cash, 2);
        let hold = Decision {
            orders: Vec::new(),
            reasoning: String::new(),
            cost: None,
        };
        let out = step_once(&data, &symbols, &mut book, &costs, 5, 2, &hold);
        assert_eq!(out.ret, marked / prev - 1.0);
        assert!(book.pending.is_empty());
    }

    /// Ruin under the fixed decision delay leaves no queued submission behind
    /// in the book's snapshot state.
    #[test]
    fn ruin_clears_delayed_submissions() {
        let data = negative_mark_fixture();
        let symbols = data.symbols();
        let costs = CostModel {
            fixed_delay: Some(crate::costs::FixedDecisionDelay::Fifo { bars: 1 }),
            ..CostModel::default()
        };
        let mut book = Book::new(&symbols, 5);
        for t in 0..3 {
            let d = equal_weight(&data, &book, t);
            step_once(&data, &symbols, &mut book, &costs, 5, t, &d);
        }
        assert!(book.shares.values().all(|&q| q == 0.0));
        assert!(
            book.delayed_decisions.is_empty(),
            "{:?}",
            book.delayed_decisions
        );
    }

    /// Ruin is decided on the NAV the book was left at, at exactly the ruin
    /// level, and a cash residual above it cannot revive a ruined book.
    #[test]
    fn a_ruined_book_stays_ruined_whatever_its_cash_residual() {
        let data = Dataset::from_csv("date,symbol,close\nt0,A,10\nt1,A,10\nt2,A,10\n").unwrap();
        let symbols = data.symbols();
        let mut book = Book::new(&symbols, 0);
        book.prev_nav = RUIN_NAV;
        book.cash = 1.0;
        for t in 0..3 {
            let d = equal_weight(&data, &book, t);
            let out = step_once(&data, &symbols, &mut book, &CostModel::default(), 0, t, &d);
            assert_eq!(out.ret, 0.0);
            assert_eq!(book.shares["A"], 0.0, "bar {t}");
            assert_eq!(book.prev_nav, RUIN_NAV);
        }
    }

    /// A pre-trade NAV at or below zero fills nothing even when the bar's
    /// dividends leave the book funded, and that unfilled decision opens no
    /// calibration pair.
    #[test]
    fn an_unfunded_bar_rescued_by_its_dividend_opens_no_pair() {
        let data = Dataset {
            dates: (0..4).map(|t| format!("t{t}")).collect(),
            closes: BTreeMap::from([("A".to_string(), vec![10.0, 10.0, -10.0, 10.0])]),
            dividends: BTreeMap::from([("A".to_string(), vec![0.0, 0.0, 30.0, 0.0])]),
            marks: None,
        };
        let run = run_backtest(
            &data,
            &mut BuyAndHold,
            Window { start: 0, end: 4 },
            0,
            frictionless(),
        );
        // Bar 2 marks 0.1 * -10 = -1, collects 0.1 * 30 = 3 and closes at 2.
        // Bar 3 marks 3 + 1 = 4.
        let expected = [0.0, 0.0, 1.0, 1.0];
        assert_eq!(run.returns.len(), expected.len());
        for (got, want) in run.returns.iter().zip(expected) {
            assert!((got - want).abs() < 1e-12, "{:?}", run.returns);
        }
        // Decisions 0 and 1 are graded; decision 2 never filled.
        assert_eq!(run.confidences, vec![0.5, 0.5]);
        assert_eq!(run.outcomes, vec![false, true]);
    }
}
