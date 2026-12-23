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
}

impl EngineError {
    pub const fn code(self) -> u32 {
        self as u32
    }
}
