use anchor_lang::prelude::*;
use noirwire_orderbook_engine::{EngineError, TriggerError};

/// Clients match these by name or by number, so a code is never reused or
/// renumbered. Codes 1 to 99 (6001 to 6099 on the wire) are the engine's own,
/// one to one; this program's begin at 100.
#[error_code]
pub enum OrderbookError {
    #[msg("Arithmetic overflow")]
    MathOverflow = 1,
    #[msg("The engine found its state inconsistent")]
    InvariantBroken = 2,
    #[msg("The market settings cannot be run on")]
    InvalidMarketParams = 3,
    #[msg("The book does not belong to this market")]
    MarketMismatch = 4,
    #[msg("The journal cannot hold another seat")]
    JournalFull = 5,
    #[msg("The step limit is above what one order may perform")]
    StepLimitTooLarge = 6,

    #[msg("No seat at that index")]
    SeatOutOfRange = 10,
    #[msg("That seat is not open")]
    SeatNotOpen = 11,
    #[msg("The seat belongs to another key")]
    NotSeatOwner = 12,
    #[msg("Every seat is taken")]
    SeatTableFull = 13,
    #[msg("This key already holds a seat")]
    SeatAlreadyOpen = 14,
    #[msg("The seat still holds a balance, a position or an open order")]
    SeatNotEmpty = 15,
    #[msg("That seat is reserved")]
    ReservedSeat = 16,
    #[msg("That seat is not a reserved seat")]
    NotReservedSeat = 17,

    #[msg("No such token")]
    InvalidToken = 20,
    #[msg("The amount is zero")]
    ZeroAmount = 21,
    #[msg("The available balance does not cover it")]
    InsufficientBalance = 22,
    #[msg("The collateral does not cover it")]
    InsufficientCollateral = 23,
    #[msg("Equity would fall below initial margin")]
    InsufficientMargin = 24,
    #[msg("The balance would exceed the cap")]
    BalanceCapExceeded = 25,

    #[msg("The exchange is paused")]
    ExchangePaused = 30,
    #[msg("The market is paused")]
    MarketPaused = 31,
    #[msg("The market accepts only orders that shrink a position")]
    MarketReduceOnly = 32,
    #[msg("Those order flags cannot be combined")]
    InvalidOrderFlags = 33,
    #[msg("The size is below the market's minimum")]
    SizeTooSmall = 34,
    #[msg("The price is not on the tick")]
    PriceOffTick = 35,
    #[msg("The notional is below the market's minimum")]
    NotionalTooSmall = 36,
    #[msg("The price is outside the band around the mark")]
    PriceOutsideBand = 37,
    #[msg("The price feed is stale")]
    StalePrice = 38,
    #[msg("No price has been published")]
    PriceUnavailable = 39,
    #[msg("The open order limit on this market is reached")]
    TooManyOpenOrders = 40,
    #[msg("A reduce-only order would increase the position")]
    ReduceOnlyWouldIncrease = 43,
    #[msg("Risk data for a market the seat holds a position on is missing")]
    MarketDataMissing = 44,
    #[msg("The fee seat is not open")]
    FeeSeatNotOpen = 45,
    #[msg("The order's own expiry has already passed")]
    OrderExpired = 46,
    #[msg("The insurance seat is not open")]
    InsuranceSeatNotOpen = 47,
    #[msg("The order could take the position past the market's position cap")]
    PositionCapExceeded = 48,

    #[msg("No such order")]
    OrderNotFound = 50,

    #[msg("Not a perpetual market")]
    NotPerpMarket = 60,
    #[msg("The target is not liquidatable")]
    NotLiquidatable = 61,
    #[msg("A seat cannot liquidate itself")]
    SelfLiquidation = 62,
    #[msg("The target holds no position on this market")]
    NoPosition = 63,
    #[msg("A market still has a recorded shortfall")]
    ShortfallOutstanding = 64,

    #[msg("The publish time went backwards")]
    PriceTimeWentBackwards = 70,
    #[msg("The price moved more than the market allows in one update")]
    PriceMoveTooLarge = 71,
    #[msg("The price is zero")]
    ZeroPrice = 72,
    #[msg("The price was published too soon after the previous one")]
    PricePublishedTooSoon = 73,
    #[msg("The publish time is in the future")]
    PriceFromTheFuture = 74,
    #[msg("The price is above the highest the engine accepts")]
    PriceTooHigh = 75,
    #[msg("The feed has never had a price; its first is the admin's reset")]
    FeedNotSeeded = 76,
    #[msg("The market's price source is dislocated from its mark")]
    OracleDislocated = 77,
    #[msg("A price incident is open on a perp market")]
    OracleIncident = 78,
    #[msg("The source's price is older than the market allows")]
    PriceTooOld = 79,
    #[msg("The USDC guard is depegged or stale, so perps take reduce-only orders only")]
    QuoteGuardTripped = 81,

    #[msg("The seat is blocked: it may cancel, reduce, move funds and close, nothing else")]
    SeatBlocked = 90,
    #[msg("This market takes resting orders only from seats listed as its makers")]
    MakerNotListed = 91,
    #[msg("This market takes orders that match only from seats listed as its takers")]
    TakerNotListed = 92,
    #[msg("The seat already holds positions or orders on four other markets, or on eleven on the next layout")]
    SlotsFull = 93,
    #[msg("The seat's epoch cannot rise any further")]
    SeatEpochExhausted = 94,

    #[msg("The pool already holds as many live slots of this kind as its limit allows")]
    PoolKindLimit = 82,
    #[msg("The pool has no free slot left")]
    PoolFull = 83,
    #[msg("The rest of the pool is held back for privileged claims")]
    PoolReserveOnly = 84,
    #[msg("The handle names a slot that is not live with that kind and generation")]
    PoolStaleHandle = 85,
    #[msg("The pool's bytes contradict each other")]
    PoolCorrupt = 86,
    #[msg("The pool cannot shrink or grow past its account")]
    PoolCapacity = 87,

    #[msg("Only the program's upgrade authority may set up the exchange")]
    NotUpgradeAuthority = 100,
    #[msg("Only the exchange's admin may do this")]
    NotAdmin = 101,
    #[msg("Only the key the admin nominated may accept the role")]
    NotNominee = 102,
    #[msg("The gate key did not sign")]
    GateMissing = 103,
    #[msg("Only the oracle authority may publish a price")]
    NotOracle = 104,
    #[msg("The settings are outside the fixed bounds")]
    InvalidSettings = 105,
    #[msg("The exchange must keep its own rent")]
    BelowRent = 106,
    #[msg("No token is registered at that index")]
    UnknownToken = 107,
    #[msg("The token account is not the one the exchange keeps in custody")]
    WrongCustody = 108,
    #[msg("The token account is not of the expected mint")]
    WrongMint = 109,
    #[msg("The token account is not owned by the expected key")]
    WrongTokenAccountOwner = 110,
    #[msg("The token program is not the SPL Token program")]
    WrongTokenProgram = 111,
    #[msg("The token account is not initialised")]
    TokenAccountUninitialised = 112,
    #[msg("The account already exists")]
    AccountExists = 113,
    #[msg("The account does not exist")]
    AccountMissing = 114,
    #[msg("The account is not owned by this program")]
    WrongOwner = 115,
    #[msg("The account was not derived from the expected seeds")]
    WrongDerivation = 116,
    #[msg("The account is not the kind this instruction expects")]
    WrongKind = 117,
    #[msg("The account does not have its full size")]
    WrongSize = 118,
    #[msg("The account is not ready for use")]
    NotReady = 119,
    #[msg("The account is already finalised")]
    AlreadyReady = 120,
    #[msg("The account belongs to another market")]
    WrongMarket = 121,
    #[msg("The growth step is zero, too large, or past the full size")]
    InvalidGrowth = 122,
    #[msg("The signer is not one of the view's order keys")]
    NotOrderKey = 123,
    #[msg("The replacement order key is unusable")]
    InvalidOrderKey = 124,
    #[msg("The view belongs to another owner")]
    NotViewOwner = 125,
    #[msg("A market with that id already exists")]
    MarketExists = 126,
    #[msg("The market's book capacity is zero or above the book's size")]
    InvalidCapacity = 127,
    #[msg("Remaining accounts must come in groups of market, book and price feed")]
    MalformedRemainingAccounts = 128,
    #[msg("The same market was supplied twice")]
    DuplicateMarket = 129,
    #[msg("The tape or stats account cannot hold the fill")]
    CounterOverflow = 130,
    #[msg("The account data is not aligned for zero-copy access")]
    Unaligned = 131,
    #[msg("The scheduler task settings are unusable")]
    InvalidSchedule = 132,
    #[msg("The instruction's expiry time has passed")]
    Expired = 133,
    #[msg("The instruction's expiry time is more than 60 seconds ahead")]
    ExpiryTooFar = 134,
    #[msg("A market returns to active only through resume_market")]
    ResumeOnly = 135,
    #[msg("The custody account has no private permission that nobody can read through")]
    CustodyNotPrivate = 136,
    #[msg("The exchange has opened its daily limit of new seats")]
    DailySeatLimitReached = 137,
    #[msg("The seat has been used since it was opened")]
    SeatUsed = 138,
    #[msg("The custody balance has a permission, so it cannot be registered public")]
    CustodyNotPublic = 139,
    #[msg("A payout cannot go into a custody account")]
    PayoutIntoCustody = 140,
    #[msg("The price account is not the one the source is bound to")]
    WrongPriceAccount = 141,
    #[msg("The price account is not owned by the price oracle program")]
    WrongPriceAccountOwner = 142,
    #[msg("The price account does not have a price update's size")]
    WrongPriceAccountSize = 143,
    #[msg("The price account is not a price update")]
    WrongPriceAccountKind = 144,
    #[msg("The price update is not fully verified")]
    PriceNotFullyVerified = 145,
    #[msg("The price update is for another feed")]
    WrongPriceFeed = 146,
    #[msg("The price update's exponent is not the bound one")]
    WrongPriceExponent = 147,
    #[msg("A market bound to a price source takes no published price")]
    PriceSourceBound = 148,
    #[msg("The price source changes only while the market is paused")]
    PriceSourceInUse = 149,
    #[msg("The token's total in the exchange would exceed the maximum the exchange can hold")]
    CustodyCapReached = 150,
    #[msg("The owner proof does not match this action")]
    InvalidOwnerProof = 151,
    #[msg("The owner action counter does not match")]
    WrongOwnerNonce = 152,
    #[msg("The owner action expires more than 120 seconds ahead")]
    OwnerExpiryTooFar = 153,
    #[msg("The withdrawal destination is not the owner's associated token account")]
    WrongWithdrawDestination = 154,
    #[msg("This view holds no seat: a deposit takes one")]
    NotSeated = 155,
    #[msg("A deposit that takes a seat must be collateral of at least the exchange's minimum")]
    SeatDepositTooSmall = 156,
    #[msg("The ledger would grow past the most seats an account can hold")]
    LedgerTooLarge = 159,
    #[msg("The trigger book is malformed, of another version, or not the full size")]
    TriggerBookInvalid = 163,
    #[msg("The seat's index is past the capacity of the market's trigger book")]
    TriggerBookTooSmall = 164,
    // 165 was the retired-slot refusal. The number stays unused, never reassigned.
    #[msg("The trigger's size is below the market's minimum order")]
    TriggerSizeBelowMinimum = 166,
    #[msg("The trigger or worst price is zero, off the tick or too high")]
    TriggerPriceInvalid = 167,
    #[msg("The trigger would fire at once at the current mark")]
    TriggerWouldFireImmediately = 168,
    #[msg("The worst price is on the wrong side of the trigger price")]
    TriggerWorstPriceInvalid = 169,
    #[msg("The trigger's size is zero or larger than the position")]
    TriggerSizeInvalid = 170,
    #[msg("The trigger's expiry is in the past")]
    TriggerExpiryInvalid = 171,
    #[msg("The take-profit and the stop-loss would sit on the wrong sides of each other")]
    TriggerPairCrossed = 172,
    #[msg("The trigger kind is not a take-profit or a stop-loss")]
    TriggerKindInvalid = 173,
    #[msg("The market's trigger book disagrees with itself")]
    TriggerBookCorrupt = 174,
    #[msg("The exchange's layout is not active yet: only the migration instructions run")]
    LayoutNotActive = 175,
    #[msg("The exchange's layout is already active: the migration instructions are closed")]
    LayoutAlreadyActive = 176,
    #[msg("A seat holds bytes the new layout reuses and they are not zero")]
    SeatLayoutUnexpected = 177,
    #[msg("The seat scan has not covered the whole ledger")]
    LayoutScanIncomplete = 178,
    #[msg("The exchange must be paused")]
    ExchangeNotPaused = 179,
    #[msg("The exchange already has the most perpetual markets it can hold")]
    TooManyPerpMarkets = 180,
    #[msg("The market's price source has not been rebound since the earlier build")]
    MarketNotRebound = 181,
    #[msg("The vault has no free holder entry for another id")]
    VaultTableFull = 182,
    #[msg("A vault setting is outside the range its arithmetic is exact for")]
    VaultOutOfBounds = 183,
    #[msg("The trigger heap has no room for another conditional record")]
    HeapFull = 188,
    #[msg("The trigger heap's bytes contradict each other")]
    HeapCorrupt = 189,
    #[msg("The trigger heap's capacity or byte length does not fit its layout")]
    HeapCapacity = 190,
    #[msg("A risk page's bytes are too short or contradict its layout")]
    RiskPageCorrupt = 191,
    #[msg("The risk pages presented do not prove every market the reader needs")]
    RiskPageMismatch = 192,
    #[msg("The market has no risk row")]
    RiskRowMissing = 193,
    #[msg("The feature this instruction needs is switched off")]
    FeatureGateClosed = 194,
    #[msg("A price is stored with 8, 5 or 3 decimals and no other count")]
    DecimalsInvalid = 195,
    #[msg("A market's margins change only while it is reduce-only or paused, and maintenance rises by at most 100 bps, once until the market is resumed")]
    LeverageChangeUnsafe = 196,
    #[msg("The owner's signed message that opened this view can still be sent; close it once the message has expired")]
    SignedOpenStillValid = 197,
    #[msg("A seat's overflow positions do not form the chain its sidecar row records, or the pool page they are on was not given")]
    ChainIncomplete = 198,
    #[msg("A pool page is not one of pages 1 to 8, is named twice, or the call leaves one out where it must name all eight")]
    PoolPageMismatch = 199,
    #[msg("A market's maker or taker list cannot be switched on for an id of 8 or more, which no seat's list can name")]
    AccessListUnavailable = 200,
    #[msg("A cancel of every order cancels 1 to 32 orders a call")]
    CancelLimitInvalid = 201,
    #[msg("No market this reconcile names records a shortfall, so the call would only move the shared sweep")]
    NoShortfallRecorded = 202,
    #[msg("The take profit or stop loss is refused: its spec contradicts itself, or the position, the mark or the market does not allow it")]
    ExitInvalid = 203,
    #[msg("The position already carries as many exits as it may")]
    ExitLimit = 204,
    #[msg("No exit of the seat on the market answers to the handle")]
    ExitNotFound = 205,
    #[msg("A trigger pass is sent by the transaction itself, beside no instruction but this program's price sync and a compute budget")]
    FireNotAlone = 206,
    #[msg("A perp market's trigger heap holds fewer than two entries a ledger seat")]
    HeapShort = 207,
    #[msg("The heap holds as many exits beyond each position's two places as its capacity allows")]
    HeapBestEffortFull = 208,
    #[msg("Exits ride only on an order that opens or adds to a position")]
    ExitOnClosingOrder = 209,
    #[msg("A heap audit range names no region, no entry or more than 256 of them")]
    HeapAuditRange = 210,
    #[msg("The market's session is closed: only reduce-only orders run")]
    SessionClosed = 220,
    #[msg("A crypto or index market is always open")]
    SessionNotAllowed = 221,
    #[msg(
        "A session is only open or closed, and changes only to the one the market does not have"
    )]
    SessionTransitionInvalid = 222,
    #[msg("A market extension needs a known asset class and a funding scale above zero")]
    FundingSettingsInvalid = 223,
    #[msg("A session is set by the admin or the session authority the root record names")]
    SessionSignerInvalid = 224,
    #[msg("The market has an extension, and the call does not name it, writable, after its own accounts")]
    MarketExtMissing = 225,
    #[msg("An extension is attached only to a created perp market")]
    MarketExtRefused = 226,
    #[msg("The margin mode of a market where the seat holds a position, an order, an exit, or a pool slot")]
    MarginModeLocked = 235,
    #[msg("Isolated margin needs an inline slot, and all four hold something")]
    IsolatedNeedsInlineSlot = 236,
    #[msg("More taken from the bucket than its cash, or below its initial margin")]
    IsolatedBucketShort = 237,
    #[msg("The bucket is in debt and cannot return to cross margin until it is repaid")]
    IsolatedDebtOutstanding = 238,
    #[msg("The market is not held in isolated margin")]
    NotIsolated = 239,
    #[msg("Isolated margin is switched off: money goes into a bucket only to repay its debt")]
    IsolatedInflowClosed = 240,
    #[msg("A shared-budget order cannot be placed on a market held in isolated margin")]
    SharedBudgetIsolated = 241,
    #[msg("The vault is not bootstrapped")]
    VaultNotBootstrapped = 250,
    #[msg("The vault is already bootstrapped")]
    VaultAlreadyBootstrapped = 251,
    #[msg("A bootstrap needs shares, equity at or above the floor, and shares within the ceiling")]
    VaultBadBootstrap = 252,
    #[msg("The vault's door is closed to deposits")]
    VaultClosed = 253,
    #[msg("The vault takes deposits only from owners the admin allowed")]
    VaultNotAllowed = 254,
    #[msg("The deposit is below the vault's minimum")]
    VaultBelowMin = 255,
    #[msg("The deposit would take the vault past its total cap")]
    VaultCapTotal = 256,
    #[msg("The deposit would take the holder past its cap")]
    VaultCapHolder = 257,
    #[msg("The holder has no pending deposit to cancel, or nothing to claim")]
    VaultNothingPending = 258,
    #[msg("The holder holds fewer free shares than asked")]
    VaultInsufficientShares = 259,
    #[msg("A vault seat cannot be named here")]
    VaultSeat = 260,
    #[msg("Requests are taken before the cutoff and the close runs at or after it")]
    VaultCutoff = 261,
    #[msg("An owner of all zeros marks a free holder entry")]
    VaultOwnerInvalid = 262,
    #[msg("A shared-budget order comes from the owner the admin gave the budget to, and is post-only, not reduce-only and within the budget's largest notional")]
    SharedOrderInvalid = 263,
    #[msg("The deposit would leave the seat with no collateral")]
    VaultSeatWouldEmpty = 264,
    #[msg("A shortfall scan reads 1 to 4,096 seats a call")]
    ScanRange = 265,
    #[msg("A shortfall sweep is still being applied; no scan runs until it ends")]
    SweepPending = 266,
    #[msg("The apply names a risk page other than the one the pending sweep goes to next, or no sweep is pending")]
    ApplyOutOfOrder = 267,
    #[msg("The deposit inbox takes no new deposits")]
    InboxClosed = 268,
    #[msg("The deposit is below the inbox minimum")]
    DepositTooSmall = 269,
    #[msg("Every slot of the deposit inbox holds a record not yet resolved")]
    InboxFull = 270,
    #[msg("An inbox account, its vault, a token account or the token program is not the one the inbox names")]
    InboxWrongAccount = 271,
    #[msg("The acknowledged range is not the records after the last acknowledgment")]
    AckRange = 272,
    #[msg("A disposition is not credited or parked, is packed wrong, or names a record already decided")]
    DispositionInvalid = 273,
    #[msg("The sweep range is not the acknowledged records after the last sweep")]
    SweepRange = 274,
    #[msg("The record is outside the ring or not parked for a refund")]
    RefundNotDue = 275,
    #[msg("The inbox cursor is behind the base chain's acknowledgment or its ring")]
    InboxGap = 276,
    #[msg("A view is not at the address of its record's depositor")]
    InboxViewMismatch = 277,
    #[msg("The sweep acknowledgment does not match the base chain, falls, exceeds the credit, or custody does not cover it")]
    SweepMismatch = 278,
    #[msg("The inbox cursor's mode is 0 or 1, and crediting needs 1")]
    InboxModeInvalid = 279,
    #[msg("The exchange must stay paused from the freeze for the next layout to the switch")]
    MigrationNotPaused = 280,
    #[msg("A step of the move to the next layout ran before a step it needs, or after the one that ends it")]
    MigrationStepOrder = 281,
    #[msg("The switch to the next layout is missing an account, or one is not ready or not checked since the freeze")]
    MigrationIncomplete = 282,
    #[msg("A seat holds a byte or a position the next layout would read differently")]
    MigrationSeatUnconvertible = 283,
    #[msg("A take profit or stop loss of the current layout is still set; none is carried to the next")]
    MigrationTriggersLive = 284,
    #[msg("The seats' sums disagree with a market's open interest, the statistics or the meter")]
    MigrationSumMismatch = 285,
    #[msg("Custody holds less than what the seats are owed")]
    MigrationCustodyShort = 286,
    #[msg("A perp market's heap holds, or can grow to, fewer than two entries a ledger seat")]
    MigrationHeapShort = 287,
    #[msg("A pool page's reserve is not one slot for each seat it is home to, or its capacity is below it")]
    MigrationReserveShort = 288,
    #[msg("A shortfall sweep of the current layout is under way")]
    MigrationLedgerBusy = 289,
    #[msg("The markets or seats named disagree with the exchange, the root record or the freeze")]
    MigrationMarketMismatch = 290,
    #[msg("The meter's cap is below what the seats are owed")]
    MigrationCapBelowBooked = 291,
    #[msg("A count call reads 1 to 1,024 seats")]
    MigrationCountRange = 292,
    #[msg("The deposit inbox has moved since the meter step wrote the cursor: run the meter step again")]
    MigrationInboxMoved = 293,
    #[msg("Only the vault's bot key trades the vault seat, and only while the vault has one")]
    VaultBotKey = 295,
    #[msg("The vault's door is closed or an allowlist; it never opens to everyone")]
    VaultModeRefused = 296,
    #[msg("The custody cap is below what the meter books")]
    CustodyCapBelowBooked = 300,
    #[msg("The custody cap is above the largest, or the stage is not the meter's or the next one")]
    CustodyCapInvalid = 301,
    #[msg("Custody and the unswept inbox credit hold less than the meter books")]
    CustodyShort = 302,
    #[msg("The cursor is in the window and its next record is not one bound for credit that cannot be credited now")]
    InboxNotStuck = 303,
    #[msg("Another open seat holds the shared budget")]
    HouseSeatBusy = 304,
    #[msg("The house seat holds a position the funding clocks count")]
    HouseSeatNotFlat = 305,
    #[msg("A running funding clock has not settled since the exchange paused")]
    PauseNotSettled = 306,
    #[msg("The sizing settings are outside their bounds, or an asset class has no group")]
    SizingSettingsInvalid = 307,
    #[msg("A seat at maintenance would not outlast the keeper's planned latency")]
    SizingMarginUnfit = 308,
    #[msg("The group's share of the insurance fund does not cover its open interest caps")]
    SizingGroupUnfit = 309,
    #[msg("The open interest cap is above one lot on a market the sizing check cannot place")]
    SizingCapUnplaced = 310,
    #[msg("Profit above the seat's principal waits until the markets have settled")]
    ProfitWaiting = 311,
    #[msg("Loss settings out of bounds, profit wait set before the pool, or wind-down set with no dead feed limit")]
    LossSettingsInvalid = 312,
    #[msg("The pool is on and the call does not name the sidecar writable for the principal")]
    PrincipalUnnamed = 313,
    #[msg("A wind-down step came before its time")]
    WindDownEarly = 314,
    #[msg("A wind-down step is out of order, or the market is not a perp")]
    WindDownState = 315,
    #[msg("The settlement price is zero, too high, or outside the band of the market's mark")]
    WindDownPrice = 316,
    #[msg("While profit waits, a liquidation or settlement names a risk page read only that a debt mark may need")]
    DebtMarkUnnamed = 317,
    #[msg("Maintenance margin does not rise while the exchange is paused, since no seat can then add margin or reduce before it is liquidated")]
    MarginRiseWhilePaused = 326,
    #[msg("An announced rise of maintenance margin lands only a full day after the announcement and the last pause of the exchange or the market")]
    MarginRiseNotDue = 327,
    #[msg(
        "A rise of maintenance margin needs the market's extension, which records its announcement"
    )]
    MarginRiseNeedsExt = 328,
    #[msg("The deposit claim holds nothing")]
    DepositClaimEmpty = 331,
    // 332 was the refusal of an inbox that had released a record at the migration. The
    // number stays unused, never reassigned.
    #[msg("The claim book has no free entry until a claim is redeemed or the book grows")]
    ClaimBookFull = 380,
    #[msg("The claim book's bytes are not a claim book")]
    ClaimBookCorrupt = 381,
    #[msg("The claim book still owes a claim, the route is open, or a record may still reach it")]
    ClaimBookInUse = 382,
    #[msg("The group wait cannot open while profit waits across the exchange")]
    GroupWaitUnsettled = 410,
    #[msg(
        "A market's group does not change while the market is unsettled or its profit wait runs"
    )]
    GroupChangeUnsettled = 430,
}

/// Maps each engine error onto the program error of the same name, and fails
/// the build unless the two carry the same code.
macro_rules! engine_errors {
    ($($name:ident),+ $(,)?) => {
        impl From<EngineError> for OrderbookError {
            fn from(error: EngineError) -> Self {
                match error {
                    $(EngineError::$name => OrderbookError::$name,)+
                }
            }
        }

        $(const _: () = assert!(OrderbookError::$name as u32 == EngineError::$name as u32);)+
    };
}

engine_errors!(
    MathOverflow,
    InvariantBroken,
    InvalidMarketParams,
    MarketMismatch,
    JournalFull,
    StepLimitTooLarge,
    SeatOutOfRange,
    SeatNotOpen,
    NotSeatOwner,
    SeatTableFull,
    SeatAlreadyOpen,
    SeatNotEmpty,
    ReservedSeat,
    NotReservedSeat,
    InvalidToken,
    ZeroAmount,
    InsufficientBalance,
    InsufficientCollateral,
    InsufficientMargin,
    BalanceCapExceeded,
    ExchangePaused,
    MarketPaused,
    MarketReduceOnly,
    InvalidOrderFlags,
    SizeTooSmall,
    PriceOffTick,
    NotionalTooSmall,
    PriceOutsideBand,
    StalePrice,
    PriceUnavailable,
    TooManyOpenOrders,
    ReduceOnlyWouldIncrease,
    MarketDataMissing,
    FeeSeatNotOpen,
    OrderExpired,
    InsuranceSeatNotOpen,
    PositionCapExceeded,
    OrderNotFound,
    NotPerpMarket,
    NotLiquidatable,
    SelfLiquidation,
    NoPosition,
    ShortfallOutstanding,
    PriceTimeWentBackwards,
    PriceMoveTooLarge,
    ZeroPrice,
    PricePublishedTooSoon,
    PriceFromTheFuture,
    PriceTooHigh,
    FeedNotSeeded,
    OracleDislocated,
    OracleIncident,
    PriceTooOld,
    QuoteGuardTripped,
    SeatBlocked,
    MakerNotListed,
    TakerNotListed,
    SlotsFull,
    SeatEpochExhausted,
    PoolKindLimit,
    PoolFull,
    PoolReserveOnly,
    PoolStaleHandle,
    PoolCorrupt,
    PoolCapacity,
    VaultTableFull,
    VaultOutOfBounds,
    HeapFull,
    HeapCorrupt,
    HeapCapacity,
    RiskPageCorrupt,
    RiskPageMismatch,
    RiskRowMissing,
    LeverageChangeUnsafe,
    ChainIncomplete,
    AccessListUnavailable,
    NoShortfallRecorded,
    ExitInvalid,
    ExitLimit,
    ExitNotFound,
    HeapBestEffortFull,
    ExitOnClosingOrder,
    HeapAuditRange,
    SessionClosed,
    SessionNotAllowed,
    SessionTransitionInvalid,
    FundingSettingsInvalid,
    MarginModeLocked,
    IsolatedNeedsInlineSlot,
    IsolatedBucketShort,
    IsolatedDebtOutstanding,
    NotIsolated,
    IsolatedInflowClosed,
    SharedBudgetIsolated,
    VaultNotBootstrapped,
    VaultAlreadyBootstrapped,
    VaultBadBootstrap,
    VaultClosed,
    VaultNotAllowed,
    VaultBelowMin,
    VaultCapTotal,
    VaultCapHolder,
    VaultNothingPending,
    VaultInsufficientShares,
    VaultSeat,
    VaultCutoff,
    VaultOwnerInvalid,
    SharedOrderInvalid,
    VaultSeatWouldEmpty,
    ScanRange,
    SweepPending,
    ApplyOutOfOrder,
    MigrationNotPaused,
    MigrationStepOrder,
    MigrationIncomplete,
    MigrationSeatUnconvertible,
    MigrationTriggersLive,
    MigrationSumMismatch,
    MigrationCustodyShort,
    MigrationHeapShort,
    MigrationReserveShort,
    MigrationLedgerBusy,
    MigrationMarketMismatch,
    MigrationCapBelowBooked,
    MigrationCountRange,
    VaultBotKey,
    VaultModeRefused,
    CustodyCapReached,
    CustodyCapBelowBooked,
    CustodyCapInvalid,
    CustodyShort,
    SizingSettingsInvalid,
    SizingMarginUnfit,
    SizingGroupUnfit,
    SizingCapUnplaced,
    ProfitWaiting,
    LossSettingsInvalid,
    PrincipalUnnamed,
    WindDownEarly,
    WindDownState,
    WindDownPrice,
);

/// Lifts an engine refusal into this program's error space without losing the code.
pub fn engine(error: EngineError) -> Error {
    OrderbookError::from(error).into()
}

/// The program error of each trigger refusal. Exhaustive, so a new engine variant
/// stops the build until it has a code.
pub fn trigger_code(error: TriggerError) -> OrderbookError {
    match error {
        TriggerError::BadLayout => OrderbookError::TriggerBookInvalid,
        TriggerError::Corrupt => OrderbookError::TriggerBookCorrupt,
        TriggerError::SeatOutOfRange => OrderbookError::TriggerBookTooSmall,
        TriggerError::SeatNotOpen => OrderbookError::SeatNotOpen,
        TriggerError::NotSeatOwner => OrderbookError::NotSeatOwner,
        TriggerError::NotPerpMarket => OrderbookError::NotPerpMarket,
        TriggerError::MarketMismatch => OrderbookError::MarketMismatch,
        TriggerError::NoPosition => OrderbookError::NoPosition,
        TriggerError::SizeBelowMinimum => OrderbookError::TriggerSizeBelowMinimum,
        TriggerError::FillExceedsSize | TriggerError::InvalidSize => {
            OrderbookError::TriggerSizeInvalid
        }
        TriggerError::MarkNotFresh => OrderbookError::StalePrice,
        TriggerError::InvalidPrice => OrderbookError::TriggerPriceInvalid,
        TriggerError::WouldFireImmediately => OrderbookError::TriggerWouldFireImmediately,
        TriggerError::InvalidWorstPrice => OrderbookError::TriggerWorstPriceInvalid,
        TriggerError::InvalidExpiry => OrderbookError::TriggerExpiryInvalid,
        TriggerError::CrossedPair => OrderbookError::TriggerPairCrossed,
        TriggerError::Engine(error) => OrderbookError::from(error),
    }
}

/// Lifts a trigger refusal into this program's error space.
pub fn trigger(error: TriggerError) -> Error {
    trigger_code(error).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_numbers_left_empty_are_never_assigned_to_an_error() {
        let source = include_str!("errors.rs");
        for gap in [80, 157, 158, 165] {
            let assigned = format!("= {gap},");
            assert!(!source.contains(&assigned), "{gap} is assigned");
        }
    }

    #[test]
    fn every_trigger_refusal_has_a_program_code_and_the_new_ones_keep_their_numbers() {
        let all = [
            TriggerError::BadLayout,
            TriggerError::Corrupt,
            TriggerError::SeatOutOfRange,
            TriggerError::SeatNotOpen,
            TriggerError::NotSeatOwner,
            TriggerError::NotPerpMarket,
            TriggerError::MarketMismatch,
            TriggerError::NoPosition,
            TriggerError::SizeBelowMinimum,
            TriggerError::FillExceedsSize,
            TriggerError::MarkNotFresh,
            TriggerError::InvalidPrice,
            TriggerError::WouldFireImmediately,
            TriggerError::InvalidWorstPrice,
            TriggerError::InvalidSize,
            TriggerError::InvalidExpiry,
            TriggerError::CrossedPair,
            TriggerError::Engine(EngineError::MathOverflow),
        ];
        for error in all {
            assert!(trigger_code(error) as u32 >= 1, "{error:?}");
        }
        let numbered = [
            (OrderbookError::TriggerBookInvalid, 163),
            (OrderbookError::TriggerBookTooSmall, 164),
            (OrderbookError::TriggerSizeBelowMinimum, 166),
            (OrderbookError::TriggerPriceInvalid, 167),
            (OrderbookError::TriggerWouldFireImmediately, 168),
            (OrderbookError::TriggerWorstPriceInvalid, 169),
            (OrderbookError::TriggerSizeInvalid, 170),
            (OrderbookError::TriggerExpiryInvalid, 171),
            (OrderbookError::TriggerPairCrossed, 172),
            (OrderbookError::TriggerKindInvalid, 173),
            (OrderbookError::TriggerBookCorrupt, 174),
            (OrderbookError::LayoutNotActive, 175),
            (OrderbookError::LayoutAlreadyActive, 176),
            (OrderbookError::SeatLayoutUnexpected, 177),
            (OrderbookError::LayoutScanIncomplete, 178),
            (OrderbookError::ExchangeNotPaused, 179),
            (OrderbookError::TooManyPerpMarkets, 180),
            (OrderbookError::MarketNotRebound, 181),
            (OrderbookError::FeatureGateClosed, 194),
            (OrderbookError::DecimalsInvalid, 195),
            (OrderbookError::LeverageChangeUnsafe, 196),
            (OrderbookError::SignedOpenStillValid, 197),
            (OrderbookError::ChainIncomplete, 198),
            (OrderbookError::PoolPageMismatch, 199),
            (OrderbookError::AccessListUnavailable, 200),
            (OrderbookError::CancelLimitInvalid, 201),
            (OrderbookError::NoShortfallRecorded, 202),
            (OrderbookError::ExitInvalid, 203),
            (OrderbookError::ExitLimit, 204),
            (OrderbookError::ExitNotFound, 205),
            (OrderbookError::FireNotAlone, 206),
            (OrderbookError::HeapShort, 207),
            (OrderbookError::HeapBestEffortFull, 208),
            (OrderbookError::ExitOnClosingOrder, 209),
            (OrderbookError::HeapAuditRange, 210),
            (OrderbookError::SessionClosed, 220),
            (OrderbookError::SessionNotAllowed, 221),
            (OrderbookError::SessionTransitionInvalid, 222),
            (OrderbookError::FundingSettingsInvalid, 223),
            (OrderbookError::SessionSignerInvalid, 224),
            (OrderbookError::MarketExtMissing, 225),
            (OrderbookError::MarketExtRefused, 226),
            (OrderbookError::MarginModeLocked, 235),
            (OrderbookError::IsolatedNeedsInlineSlot, 236),
            (OrderbookError::IsolatedBucketShort, 237),
            (OrderbookError::IsolatedDebtOutstanding, 238),
            (OrderbookError::NotIsolated, 239),
            (OrderbookError::IsolatedInflowClosed, 240),
            (OrderbookError::SharedBudgetIsolated, 241),
            (OrderbookError::VaultNotBootstrapped, 250),
            (OrderbookError::VaultAlreadyBootstrapped, 251),
            (OrderbookError::VaultBadBootstrap, 252),
            (OrderbookError::VaultClosed, 253),
            (OrderbookError::VaultNotAllowed, 254),
            (OrderbookError::VaultBelowMin, 255),
            (OrderbookError::VaultCapTotal, 256),
            (OrderbookError::VaultCapHolder, 257),
            (OrderbookError::VaultNothingPending, 258),
            (OrderbookError::VaultInsufficientShares, 259),
            (OrderbookError::VaultSeat, 260),
            (OrderbookError::VaultCutoff, 261),
            (OrderbookError::VaultOwnerInvalid, 262),
            (OrderbookError::SharedOrderInvalid, 263),
            (OrderbookError::VaultSeatWouldEmpty, 264),
            (OrderbookError::VaultBotKey, 295),
            (OrderbookError::VaultModeRefused, 296),
            (OrderbookError::CustodyCapBelowBooked, 300),
            (OrderbookError::CustodyCapInvalid, 301),
            (OrderbookError::CustodyShort, 302),
            (OrderbookError::InboxNotStuck, 303),
            (OrderbookError::HouseSeatBusy, 304),
            (OrderbookError::HouseSeatNotFlat, 305),
            (OrderbookError::PauseNotSettled, 306),
            (OrderbookError::SizingSettingsInvalid, 307),
            (OrderbookError::SizingMarginUnfit, 308),
            (OrderbookError::SizingGroupUnfit, 309),
            (OrderbookError::SizingCapUnplaced, 310),
            (OrderbookError::ProfitWaiting, 311),
            (OrderbookError::LossSettingsInvalid, 312),
            (OrderbookError::PrincipalUnnamed, 313),
            (OrderbookError::WindDownEarly, 314),
            (OrderbookError::WindDownState, 315),
            (OrderbookError::WindDownPrice, 316),
            (OrderbookError::MarginRiseWhilePaused, 326),
            (OrderbookError::MarginRiseNotDue, 327),
            (OrderbookError::MarginRiseNeedsExt, 328),
            (OrderbookError::GroupWaitUnsettled, 410),
            (OrderbookError::GroupChangeUnsettled, 430),
        ];
        for (error, number) in numbered {
            assert_eq!(error as u32, number);
        }
        assert_eq!(
            trigger_code(TriggerError::Corrupt) as u32,
            OrderbookError::TriggerBookCorrupt as u32
        );
        assert_eq!(
            trigger_code(TriggerError::BadLayout) as u32,
            OrderbookError::TriggerBookInvalid as u32
        );
        assert_eq!(
            trigger_code(TriggerError::Engine(EngineError::NoPosition)) as u32,
            OrderbookError::NoPosition as u32
        );
    }
}
