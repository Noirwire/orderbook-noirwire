pub type EngineResult<T> = Result<T, EngineError>;

/// Every way a call can be refused. The numeric codes are stable: the wrapping program
/// maps them one to one onto its own error codes, so a code is never reused or renumbered.
///
/// RULES 3: errors are public, so none of them is caused by the contents of a book.
/// What the book decides is reported in `PlaceStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum EngineError {
    MathOverflow = 1,
    InvariantBroken = 2,
    InvalidMarketParams = 3,
    MarketMismatch = 4,
    JournalFull = 5,
    StepLimitTooLarge = 6,

    SeatOutOfRange = 10,
    SeatNotOpen = 11,
    NotSeatOwner = 12,
    SeatTableFull = 13,
    SeatAlreadyOpen = 14,
    SeatNotEmpty = 15,
    ReservedSeat = 16,
    NotReservedSeat = 17,

    InvalidToken = 20,
    ZeroAmount = 21,
    InsufficientBalance = 22,
    InsufficientCollateral = 23,
    InsufficientMargin = 24,
    BalanceCapExceeded = 25,

    ExchangePaused = 30,
    MarketPaused = 31,
    MarketReduceOnly = 32,
    InvalidOrderFlags = 33,
    SizeTooSmall = 34,
    PriceOffTick = 35,
    NotionalTooSmall = 36,
    PriceOutsideBand = 37,
    StalePrice = 38,
    PriceUnavailable = 39,
    TooManyOpenOrders = 40,
    ReduceOnlyWouldIncrease = 43,
    MarketDataMissing = 44,
    FeeSeatNotOpen = 45,
    OrderExpired = 46,
    InsuranceSeatNotOpen = 47,
    PositionCapExceeded = 48,

    OrderNotFound = 50,

    NotPerpMarket = 60,
    NotLiquidatable = 61,
    SelfLiquidation = 62,
    NoPosition = 63,
    ShortfallOutstanding = 64,

    PriceTimeWentBackwards = 70,
    PriceMoveTooLarge = 71,
    ZeroPrice = 72,
    PricePublishedTooSoon = 73,
    PriceFromTheFuture = 74,
    PriceTooHigh = 75,
    FeedNotSeeded = 76,
    OracleDislocated = 77,
    OracleIncident = 78,
    PriceTooOld = 79,
    QuoteGuardTripped = 81,

    SeatBlocked = 90,
    MakerNotListed = 91,
    TakerNotListed = 92,
    /// RULES 6: the seat already holds positions or orders on `SEAT_SLOTS` other markets,
    /// or on `MAX_POSITIONS - 1` where the call has the pool for overflow positions.
    SlotsFull = 93,
    /// RULES 12: the seat's epoch is at `u32::MAX` and cannot rise, so neither a
    /// generation rollover nor an owner key reset of the seat can proceed.
    SeatEpochExhausted = 94,

    /// The pool holds as many live slots of this kind as its limit allows.
    PoolKindLimit = 82,
    /// The pool has no free slot and no never-used slot left.
    PoolFull = 83,
    /// What is left of the pool is held back for privileged claims.
    PoolReserveOnly = 84,
    /// The handle names a slot that is not live with that kind and generation.
    PoolStaleHandle = 85,
    /// The pool's bytes contradict each other, or are too short or misaligned.
    PoolCorrupt = 86,
    /// The capacity would shrink, or the byte slice cannot hold that many slots.
    PoolCapacity = 87,

    /// The vault's holder table has no free entry for another id.
    VaultTableFull = 182,
    /// A vault setting is outside the range its arithmetic is exact for.
    VaultOutOfBounds = 183,

    /// The trigger heap has no room for another conditional record.
    HeapFull = 188,
    /// The trigger heap's bytes contradict each other, or an id does not name the
    /// entry it should.
    HeapCorrupt = 189,
    /// The capacity would shrink, or the byte slice does not fit the layout.
    HeapCapacity = 190,

    /// A risk page's bytes are too short, or contradict the page's own layout.
    RiskPageCorrupt = 191,
    /// The risk pages presented do not prove the reader holds every market it needs.
    RiskPageMismatch = 192,
    /// The market has no row: its bit is not in the created mask.
    RiskRowMissing = 193,

    /// A change of a market's margins while it takes orders that open positions, a rise
    /// of its maintenance margin by more than `MAX_MM_RISE_BPS` in one update, or a second
    /// rise before the market is resumed.
    LeverageChangeUnsafe = 196,

    /// A seat's overflow positions are not exactly the chain its sidecar row records on its
    /// home page, or that page was not given.
    ChainIncomplete = 198,

    /// A market's maker or taker list switched on for an id no seat's list can name: a
    /// seat's lists are one bit per id 0 to 7.
    AccessListUnavailable = 200,

    /// A reconcile call on the next layout names no market that records a shortfall, so it
    /// could only move the sweep every caller shares.
    NoShortfallRecorded = 202,

    /// A take profit or stop loss the rules refuse: a spec that contradicts itself, or one
    /// the position, the mark or the market's settings do not allow.
    ExitInvalid = 203,
    /// The position already carries as many exits as it may.
    ExitLimit = 204,
    /// No exit of the seat on the market answers to the handle: it never existed, was
    /// released, or belongs to another seat or market.
    ExitNotFound = 205,

    /// The market's heap holds as many exits beyond the two places of each position as its
    /// capacity less two entries a ledger seat allows.
    HeapBestEffortFull = 208,
    /// Exits ride only on an order that opens or adds to a position: never on a
    /// reduce-only order, one against the position the seat holds, or a shared-budget one.
    ExitOnClosingOrder = 209,
    /// A heap audit range names no region, no entry or more than 256 of them.
    HeapAuditRange = 210,

    /// An order that is not reduce-only in a market whose session is closed.
    SessionClosed = 220,
    /// A close of a market whose asset class is always open: crypto or index.
    SessionNotAllowed = 221,
    /// A session change to the session the market already has, or to one that is neither
    /// open nor closed.
    SessionTransitionInvalid = 222,
    /// A market extension's settings: an unknown asset class, or a funding scale of zero.
    FundingSettingsInvalid = 223,

    /// The margin mode of a market where the seat holds a position, an open lot, a
    /// resting order or an exit, or of a market it holds in the pool.
    MarginModeLocked = 235,
    /// Isolated margin needs an inline slot, and all four hold something.
    IsolatedNeedsInlineSlot = 236,
    /// More taken from a bucket than its cash, or so much that it falls below initial
    /// margin.
    IsolatedBucketShort = 237,
    /// A bucket in debt cannot return to cross margin until the debt is repaid.
    IsolatedDebtOutstanding = 238,
    /// A bucket move on a market the seat does not hold in isolated margin.
    NotIsolated = 239,
    /// While isolated margin is switched off, money goes into a bucket only to repay its
    /// debt.
    IsolatedInflowClosed = 240,
    /// A shared-budget order on a market the seat holds in isolated margin.
    SharedBudgetIsolated = 241,

    /// A vault request or close before the vault is bootstrapped.
    VaultNotBootstrapped = 250,
    /// A second bootstrap of the vault.
    VaultAlreadyBootstrapped = 251,
    /// A bootstrap with no shares, no equity, equity below the floor or shares above the
    /// ceiling.
    VaultBadBootstrap = 252,
    /// A deposit request while the vault's door is closed.
    VaultClosed = 253,
    /// A deposit request in allowlist mode from an owner the admin has not allowed.
    VaultNotAllowed = 254,
    /// A deposit request of nothing, or of less than the vault's minimum.
    VaultBelowMin = 255,
    /// A deposit request that would take the vault past its total cap.
    VaultCapTotal = 256,
    /// A deposit request that would take one holder past its cap.
    VaultCapHolder = 257,
    /// A cancel with no pending deposit, or a claim with nothing owed.
    VaultNothingPending = 258,
    /// A withdrawal request of more shares than the holder holds free.
    VaultInsufficientShares = 259,
    /// A vault seat or the vault's escrow seat where neither may be named.
    VaultSeat = 260,
    /// A request, cancel or withdrawal request at or after the cutoff, or a close
    /// before it.
    VaultCutoff = 261,
    /// An all-zero owner, which marks a free holder entry.
    VaultOwnerInvalid = 262,
    /// A shared-budget order that is not post-only, is reduce-only, is above the budget's
    /// largest notional, or comes from a seat whose owner the budget is not bound to.
    SharedOrderInvalid = 263,
    /// A deposit request that would leave the requester's seat with no collateral.
    VaultSeatWouldEmpty = 264,

    /// A shortfall scan reads 1 to `SCAN_SEATS_PER_CALL` seats a call.
    ScanRange = 265,
    /// A scan finished a sweep that is still being applied at the current debt epoch, so
    /// no scan runs until the apply calls end it.
    SweepPending = 266,
    /// An apply names a risk page other than the next one the pending sweep goes to, or no
    /// sweep is pending.
    ApplyOutOfOrder = 267,

    /// The exchange is not paused, which the move to the next layout needs from its freeze
    /// to its switch.
    MigrationNotPaused = 280,
    /// A step of the move ran before a step it needs, or after the step that ends it.
    MigrationStepOrder = 281,
    /// The switch to the next layout is missing an account, or one is not ready or not
    /// checked since the freeze.
    MigrationIncomplete = 282,
    /// A seat holds a byte or a position the next layout would read differently.
    MigrationSeatUnconvertible = 283,
    /// A take profit or stop loss of the current layout is still set; none is carried.
    MigrationTriggersLive = 284,
    /// The seats' sums disagree with a market's open interest, the statistics or the meter.
    MigrationSumMismatch = 285,
    /// Custody holds less than what the seats are owed.
    MigrationCustodyShort = 286,
    /// A perp market's heap holds, or can grow to, fewer than two entries a ledger seat.
    MigrationHeapShort = 287,
    /// A pool page's reserve is not one slot for each seat it is home to, or its capacity
    /// is below that reserve.
    MigrationReserveShort = 288,
    /// A shortfall sweep of the current layout is under way.
    MigrationLedgerBusy = 289,
    /// The markets or seats named disagree with the exchange, the root record or the
    /// freeze.
    MigrationMarketMismatch = 290,
    /// The meter's cap is below what the seats are owed.
    MigrationCapBelowBooked = 291,
    /// A count call reads 1 to `COUNT_SEATS_PER_CALL` seats.
    MigrationCountRange = 292,

    /// A vault trading call signed by a key other than the vault's bot key, or while the
    /// vault has none.
    VaultBotKey = 295,
    /// A vault door other than closed or an allowlist: open, any owner could fill the table.
    VaultModeRefused = 296,

    /// An inflow would book more than the custody meter's cap.
    CustodyCapReached = 150,
    /// A custody cap below what the meter books.
    CustodyCapBelowBooked = 300,
    /// A custody cap above the largest, or a stage that is not the meter's or the next one.
    CustodyCapInvalid = 301,
    /// A cap rise while custody and the unswept credit hold less than the meter books.
    CustodyShort = 302,

    /// Sizing settings outside their bounds, or an asset class with no group.
    SizingSettingsInvalid = 307,
    /// Margins a seat at maintenance does not outlast the keeper's planned latency with.
    SizingMarginUnfit = 308,
    /// Open interest caps a group's share of the insurance fund does not cover.
    SizingGroupUnfit = 309,
    /// An open interest cap above one lot on a market the group rule cannot place.
    SizingCapUnplaced = 310,

    /// A collateral withdrawal above the seat's principal while profit waits.
    ProfitWaiting = 311,
    /// Loss settings outside their bounds, or a loss feature set without what it needs.
    LossSettingsInvalid = 312,
    /// The pool is on and the call does not name the sidecar writable for the principal.
    PrincipalUnnamed = 313,
    /// A wind-down started before its time: no dead feed limit is set, or a publish time
    /// the feed shows is within it.
    WindDownEarly = 314,
    /// A wind-down step out of order, or on a market that is not a perp.
    WindDownState = 315,
    /// A settlement price of zero, above `MAX_PRICE` or outside the market's
    /// `max_move_bps` of its mark, or a market with no mark.
    WindDownPrice = 316,
}

impl EngineError {
    pub const fn code(self) -> u32 {
        self as u32
    }
}
