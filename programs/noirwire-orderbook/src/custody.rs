use anchor_lang::prelude::*;
use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};
#[cfg(not(test))]
use anchor_lang::solana_program::program::invoke_signed;

use ephemeral_rollups_sdk::access_control::structs::{
    ACCOUNT_SIGNATURES_FLAG, TX_BALANCES_FLAG, TX_LOGS_FLAG, TX_MESSAGE_FLAG,
};
use ephemeral_rollups_sdk::consts::{ESPL_TOKEN_PROGRAM_ID, PERMISSION_PROGRAM_ID};

use noirwire_orderbook_engine::BALANCE_CAP;

use crate::errors::OrderbookError;
use crate::state::{Exchange, TokenInfo, CUSTODY_SEED, PERMISSION_SEED};

#[cfg(all(test, target_os = "solana"))]
compile_error!("a test build moves tokens in place, never by the token program: it must not be built for the chain");

pub const TOKEN_PROGRAM_ID: Pubkey = pubkey!("TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA");
pub const ASSOCIATED_TOKEN_PROGRAM_ID: Pubkey =
    pubkey!("ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL");

/// The SPL Token account layout, as far as this program reads it.
const TOKEN_ACCOUNT_LEN: usize = 165;
const MINT_OFFSET: usize = 0;
const OWNER_OFFSET: usize = 32;
const AMOUNT_OFFSET: usize = 64;
const DELEGATE_OFFSET: usize = 72;
const STATE_OFFSET: usize = 108;
const STATE_INITIALIZED: u8 = 1;
const TRANSFER_INSTRUCTION: u8 = 3;

pub struct TokenAccount {
    pub mint: Pubkey,
    pub owner: Pubkey,
    pub amount: u64,
}

/// RULES 11: the most of one token the exchange can hold, fixed at a seat's own
/// balance limit. A custody account that holds no more than this keeps every seat's
/// balance of the token below it, so a seat's limit never answers a deposit.
pub fn require_within_ceiling(custody_amount: u64) -> Result<()> {
    require!(
        custody_amount <= BALANCE_CAP,
        OrderbookError::CustodyCapReached
    );
    Ok(())
}

/// Reads an SPL token account, refusing anything the token program does not own.
pub fn token_account(info: &AccountInfo) -> Result<TokenAccount> {
    require_keys_eq!(
        *info.owner,
        TOKEN_PROGRAM_ID,
        OrderbookError::WrongTokenProgram
    );
    let data = info.try_borrow_data()?;
    require!(
        data.len() == TOKEN_ACCOUNT_LEN,
        OrderbookError::TokenAccountUninitialised
    );
    require!(
        data[STATE_OFFSET] == STATE_INITIALIZED,
        OrderbookError::TokenAccountUninitialised
    );
    let key = |at: usize| Pubkey::new_from_array(data[at..at + 32].try_into().unwrap());
    Ok(TokenAccount {
        mint: key(MINT_OFFSET),
        owner: key(OWNER_OFFSET),
        amount: u64::from_le_bytes(data[AMOUNT_OFFSET..AMOUNT_OFFSET + 8].try_into().unwrap()),
    })
}

/// The associated token account of `owner` for `mint`: where custody keeps a token.
pub fn associated_token_address(owner: &Pubkey, mint: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(
        &[owner.as_ref(), TOKEN_PROGRAM_ID.as_ref(), mint.as_ref()],
        &ASSOCIATED_TOKEN_PROGRAM_ID,
    )
    .0
}

/// The custody token account of one registered token, checked on every call:
/// the address the exchange recorded, with `custody_authority` the one the
/// token was registered with, owned by the token program, holding the
/// registered mint, and owned by that custody authority.
pub fn checked_custody(
    token: &TokenInfo,
    custody_authority: &Pubkey,
    account: &AccountInfo,
) -> Result<TokenAccount> {
    require_keys_eq!(*account.key, token.custody, OrderbookError::WrongCustody);
    require_keys_eq!(
        *custody_authority,
        token.custody_authority()?,
        OrderbookError::WrongDerivation
    );
    checked_holding(account, &token.mint, custody_authority)
}

/// The custody side of a token movement: the SPL Token program, the token
/// registered at `token_index`, and its custody account as `checked_custody`
/// checks it, in that order.
pub(crate) fn custody_leg<'a>(
    exchange: &'a Exchange,
    token_index: u8,
    custody_authority: &AccountInfo,
    custody: &AccountInfo,
    token_program: &AccountInfo,
) -> Result<&'a TokenInfo> {
    require_token_program(token_program)?;
    let token = exchange.token(token_index)?;
    checked_custody(token, custody_authority.key, custody)?;
    Ok(token)
}

/// The permission account layout, as the permission program writes it on
/// Solana: discriminator, bump, the guarded account, whether a member list is
/// present, the member count, then one flag byte and one key per member.
const PERMISSION_ACCOUNT_OFFSET: usize = 2;
const PERMISSION_PRIVATE_OFFSET: usize = 34;
const PERMISSION_COUNT_OFFSET: usize = 35;
const PERMISSION_MEMBERS_OFFSET: usize = 39;
const MEMBER_LEN: usize = 33;
const PRIVATE: u8 = 1;
const MEMBER_READS: u8 =
    TX_LOGS_FLAG | TX_BALANCES_FLAG | TX_MESSAGE_FLAG | ACCOUNT_SIGNATURES_FLAG;

/// Security: a custody balance anyone can read publishes the sum of every
/// seat's holdings of that token and every deposit and payout as it happens.
/// A token is registered only with a custody balance that is private.
///
/// A custody token account is the rollup's face of an ephemeral token balance,
/// and the permission guards that balance. `permission` must be the one
/// address the permission program derives for it, be owned by the permission
/// program, name that balance, be private, and list no member with any read
/// flag. The check is made once: every later change needs the custody
/// authority's signature, which this program gives to nothing but a token
/// transfer. SECURITY.md has the reasoning.
pub fn require_sealed_custody(
    custody_authority: &Pubkey,
    mint: &Pubkey,
    permission: &AccountInfo,
) -> Result<()> {
    let balance = require_custody_permission_address(custody_authority, mint, permission)?;
    require_keys_eq!(
        *permission.owner,
        PERMISSION_PROGRAM_ID,
        OrderbookError::CustodyNotPrivate
    );
    let data = permission.try_borrow_data()?;
    let sealed = data
        .get(PERMISSION_ACCOUNT_OFFSET..PERMISSION_PRIVATE_OFFSET)
        .is_some_and(|guarded| guarded == balance.as_ref())
        && data.get(PERMISSION_PRIVATE_OFFSET) == Some(&PRIVATE)
        && no_member_reads(&data);
    require!(sealed, OrderbookError::CustodyNotPrivate);
    Ok(())
}

/// A custody registered public must have no permission at all, so the
/// recorded visibility is true when it is recorded: `permission`, the one
/// address the permission program derives for the custody balance, holds
/// nothing and belongs to no program.
///
/// Security: this is checked once. Whether a permission can be attached to
/// the balance later is the token program's rule, not this program's.
pub fn require_public_custody(
    custody_authority: &Pubkey,
    mint: &Pubkey,
    permission: &AccountInfo,
) -> Result<()> {
    require_custody_permission_address(custody_authority, mint, permission)?;
    require!(
        permission.data_is_empty() && *permission.owner == anchor_lang::system_program::ID,
        OrderbookError::CustodyNotPublic
    );
    Ok(())
}

/// Checks `permission` is the permission address of the custody balance of
/// `mint`, and returns that balance's address.
fn require_custody_permission_address(
    custody_authority: &Pubkey,
    mint: &Pubkey,
    permission: &AccountInfo,
) -> Result<Pubkey> {
    let (balance, _) = Pubkey::find_program_address(
        &[custody_authority.as_ref(), mint.as_ref()],
        &ESPL_TOKEN_PROGRAM_ID,
    );
    let (expected, _) =
        Pubkey::find_program_address(&[PERMISSION_SEED, balance.as_ref()], &PERMISSION_PROGRAM_ID);
    require_keys_eq!(*permission.key, expected, OrderbookError::WrongDerivation);
    Ok(balance)
}

fn no_member_reads(data: &[u8]) -> bool {
    let Some(count) = data
        .get(PERMISSION_COUNT_OFFSET..PERMISSION_MEMBERS_OFFSET)
        .and_then(|bytes| bytes.try_into().ok())
        .map(u32::from_le_bytes)
    else {
        return false;
    };
    let Some(members) = usize::try_from(count)
        .ok()
        .and_then(|count| count.checked_mul(MEMBER_LEN))
        .and_then(|len| PERMISSION_MEMBERS_OFFSET.checked_add(len))
        .and_then(|end| data.get(PERMISSION_MEMBERS_OFFSET..end))
    else {
        return false;
    };
    members
        .chunks_exact(MEMBER_LEN)
        .all(|member| member[0] & MEMBER_READS == 0)
}

/// A token account of `mint` that `owner` controls, as the counterparty of a
/// deposit or a payout.
pub fn checked_holding(
    account: &AccountInfo,
    mint: &Pubkey,
    owner: &Pubkey,
) -> Result<TokenAccount> {
    let parsed = token_account(account)?;
    require_keys_eq!(parsed.mint, *mint, OrderbookError::WrongMint);
    require_keys_eq!(parsed.owner, *owner, OrderbookError::WrongTokenAccountOwner);
    Ok(parsed)
}

/// A `checked_holding` account with no delegate, so only `owner` can move what a payout
/// leaves in it. Its close authority may be anyone: the token program lets it close the
/// account only once the account is empty, and never move its tokens.
pub fn checked_payee(account: &AccountInfo, mint: &Pubkey, owner: &Pubkey) -> Result<()> {
    checked_holding(account, mint, owner)?;
    let data = account.try_borrow_data()?;
    require!(
        data.get(DELEGATE_OFFSET..DELEGATE_OFFSET + 4) == Some(&[0u8; 4][..]),
        OrderbookError::WrongTokenAccountOwner
    );
    Ok(())
}

pub fn require_token_program(program: &AccountInfo) -> Result<()> {
    require_keys_eq!(
        *program.key,
        TOKEN_PROGRAM_ID,
        OrderbookError::WrongTokenProgram
    );
    Ok(())
}

fn transfer_instruction(
    from: &Pubkey,
    to: &Pubkey,
    authority: &Pubkey,
    amount: u64,
) -> Instruction {
    let mut data = Vec::with_capacity(9);
    data.push(TRANSFER_INSTRUCTION);
    data.extend_from_slice(&amount.to_le_bytes());
    Instruction {
        program_id: TOKEN_PROGRAM_ID,
        accounts: vec![
            AccountMeta::new(*from, false),
            AccountMeta::new(*to, false),
            AccountMeta::new_readonly(*authority, true),
        ],
        data,
    }
}

/// Moves tokens the signing depositor holds into custody.
pub fn transfer_in<'info>(
    from: &AccountInfo<'info>,
    to: &AccountInfo<'info>,
    depositor: &AccountInfo<'info>,
    amount: u64,
) -> Result<()> {
    send_transfer(from, to, depositor, amount, &[])
}

/// Pays tokens of `token` out of its custody. Only the custody authority's
/// seeds can sign it, so a payout happens only where this program decides one,
/// and they are the seeds the token was registered with, so a balance is only
/// ever paid out of its own token's custody.
pub fn transfer_out<'info>(
    from: &AccountInfo<'info>,
    to: &AccountInfo<'info>,
    custody_authority: &AccountInfo<'info>,
    token: &TokenInfo,
    amount: u64,
) -> Result<()> {
    let nonce = token.custody_nonce.to_le_bytes();
    let bump = [token.custody_bump];
    send_transfer(
        from,
        to,
        custody_authority,
        amount,
        &[&[CUSTODY_SEED, &nonce, &bump]],
    )
}

/// Moves tokens out of an account `authority` owns, signed with the authority's own seeds.
pub(crate) fn transfer_signed<'info>(
    from: &AccountInfo<'info>,
    to: &AccountInfo<'info>,
    authority: &AccountInfo<'info>,
    seeds: &[&[u8]],
    amount: u64,
) -> Result<()> {
    send_transfer(from, to, authority, amount, &[seeds])
}

/// Sends the token program's transfer of `amount` from `from` to `to`, signed by
/// `authority` or, for a program address, by `seeds`.
fn send_transfer<'info>(
    from: &AccountInfo<'info>,
    to: &AccountInfo<'info>,
    authority: &AccountInfo<'info>,
    amount: u64,
    seeds: &[&[&[u8]]],
) -> Result<()> {
    let transfer = transfer_instruction(from.key, to.key, authority.key, amount);
    let accounts = [from.clone(), to.clone(), authority.clone()];
    #[cfg(not(test))]
    invoke_signed(&transfer, &accounts, seeds)?;
    #[cfg(test)]
    tests::transferred_in_place(&transfer, &accounts, seeds)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{QuoteGuard, TOKENS};

    const TOKEN_2022_PROGRAM_ID: Pubkey = pubkey!("TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb");

    /// What the token program does with `transfer` in a unit test, which has no runtime to
    /// send it to: the amount leaves `accounts[0]` and reaches `accounts[1]`, and a holding
    /// short of it fails the call as the token program's insufficient funds (1) would.
    pub(super) fn transferred_in_place(
        transfer: &Instruction,
        accounts: &[AccountInfo],
        _seeds: &[&[&[u8]]],
    ) -> Result<()> {
        let mut amount = [0u8; 8];
        amount.copy_from_slice(&transfer.data[1..9]);
        let amount = u64::from_le_bytes(amount);
        let held = |account: &AccountInfo| {
            let data = account.try_borrow_data().unwrap();
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(&data[AMOUNT_OFFSET..AMOUNT_OFFSET + 8]);
            u64::from_le_bytes(bytes)
        };
        let set = |account: &AccountInfo, value: u64| {
            account.try_borrow_mut_data().unwrap()[AMOUNT_OFFSET..AMOUNT_OFFSET + 8]
                .copy_from_slice(&value.to_le_bytes());
        };
        let left = held(&accounts[0])
            .checked_sub(amount)
            .ok_or(ProgramError::Custom(1))?;
        set(&accounts[0], left);
        set(&accounts[1], held(&accounts[1]) + amount);
        Ok(())
    }

    #[test]
    fn custody_beyond_the_balance_limit_is_refused_and_a_large_holding_is_not() {
        assert!(require_within_ceiling(1_800_000_000).is_ok());
        assert!(require_within_ceiling(BALANCE_CAP).is_ok());
        assert_eq!(
            require_within_ceiling(BALANCE_CAP + 1),
            Err(error!(OrderbookError::CustodyCapReached))
        );
        assert_eq!(
            require_within_ceiling(u64::MAX),
            Err(error!(OrderbookError::CustodyCapReached))
        );
    }

    /// An account as the runtime hands it over: address, owning program and data.
    struct Stored {
        key: Pubkey,
        owner: Pubkey,
        lamports: u64,
        data: Vec<u8>,
    }

    impl Stored {
        fn info(&mut self) -> AccountInfo<'_> {
            let Stored {
                key,
                owner,
                lamports,
                data,
            } = self;
            AccountInfo::new(key, false, false, lamports, data, owner, false)
        }
    }

    /// An initialised SPL token account at `key` of `mint`, owned by `holder`.
    fn token_account_at(key: Pubkey, mint: Pubkey, holder: Pubkey) -> Stored {
        let mut data = vec![0; TOKEN_ACCOUNT_LEN];
        data[MINT_OFFSET..MINT_OFFSET + 32].copy_from_slice(mint.as_ref());
        data[OWNER_OFFSET..OWNER_OFFSET + 32].copy_from_slice(holder.as_ref());
        data[STATE_OFFSET] = STATE_INITIALIZED;
        Stored {
            key,
            owner: TOKEN_PROGRAM_ID,
            lamports: 0,
            data,
        }
    }

    fn program(id: Pubkey) -> Stored {
        Stored {
            key: id,
            owner: Pubkey::new_unique(),
            lamports: 0,
            data: Vec::new(),
        }
    }

    fn registered(nonce: u64) -> TokenInfo {
        let (authority, bump) =
            Pubkey::find_program_address(&[CUSTODY_SEED, &nonce.to_le_bytes()], &crate::ID);
        let mint = Pubkey::new_unique();
        TokenInfo {
            mint,
            custody: associated_token_address(&authority, &mint),
            custody_nonce: nonce,
            custody_bump: bump,
        }
    }

    fn exchange_with(tokens: [TokenInfo; TOKENS]) -> Exchange {
        Exchange {
            bump: 0,
            admin: Pubkey::new_unique(),
            pending_admin: None,
            gate: Pubkey::new_unique(),
            oracle: Pubkey::new_unique(),
            paused: false,
            max_steps: 1,
            collateral_token: 0,
            tokens,
            perp_markets: 0,
            max_seats_per_day: 1,
            seats_day: 0,
            seats_opened: 0,
            public_custody: 0,
            quote: QuoteGuard::unbound(),
            seat_capacity: 0,
            layout: 0,
            min_seat_deposit: 0,
            pause_changes: 0,
            pause_gap: 0,
            pause_changed_at: 0,
        }
    }

    /// The custody side of a movement of token 0, with the accounts the caller
    /// named, as the custody account it accepts.
    fn leg(
        exchange: &Exchange,
        authority: Pubkey,
        mut custody: Stored,
        token_program: Pubkey,
    ) -> Result<Pubkey> {
        let mut authority = program(authority);
        let mut token_program = program(token_program);
        custody_leg(
            exchange,
            0,
            &authority.info(),
            &custody.info(),
            &token_program.info(),
        )
        .map(|token| token.custody)
    }

    #[test]
    fn only_a_token_account_of_the_exact_spl_size_is_read() {
        let mint = Pubkey::new_unique();
        let holder = Pubkey::new_unique();
        let mut exact = token_account_at(Pubkey::new_unique(), mint, holder);
        let read = token_account(&exact.info()).unwrap();
        assert_eq!((read.mint, read.owner), (mint, holder));

        for len in [TOKEN_ACCOUNT_LEN - 1, TOKEN_ACCOUNT_LEN + 1, 355] {
            let mut other = token_account_at(Pubkey::new_unique(), mint, holder);
            other.data.resize(len, 0);
            assert_eq!(
                token_account(&other.info()).err(),
                Some(error!(OrderbookError::TokenAccountUninitialised))
            );
        }
    }

    #[test]
    fn a_movement_uses_only_its_own_tokens_custody_authority_and_the_spl_token_program() {
        let collateral = registered(7);
        let other = registered(8);
        let mut tokens = [TokenInfo::default(); TOKENS];
        tokens[0] = collateral;
        tokens[1] = other;
        let exchange = exchange_with(tokens);
        let authority = collateral.custody_authority().unwrap();
        let other_authority = other.custody_authority().unwrap();
        let custody = || token_account_at(collateral.custody, collateral.mint, authority);

        assert_eq!(
            leg(&exchange, authority, custody(), TOKEN_PROGRAM_ID).unwrap(),
            collateral.custody
        );
        let refused = |authority, custody, token_program| {
            leg(&exchange, authority, custody, token_program).unwrap_err()
        };
        for fake in [
            anchor_lang::system_program::ID,
            TOKEN_2022_PROGRAM_ID,
            crate::ID,
        ] {
            assert_eq!(
                refused(authority, custody(), fake),
                error!(OrderbookError::WrongTokenProgram)
            );
        }
        let substitutes = [
            token_account_at(other.custody, other.mint, other_authority),
            token_account_at(Pubkey::new_unique(), collateral.mint, authority),
            token_account_at(Pubkey::new_unique(), collateral.mint, Pubkey::new_unique()),
        ];
        for substitute in substitutes {
            assert_eq!(
                refused(authority, substitute, TOKEN_PROGRAM_ID),
                error!(OrderbookError::WrongCustody)
            );
        }
        for wrong in [other_authority, Pubkey::new_unique()] {
            assert_eq!(
                refused(wrong, custody(), TOKEN_PROGRAM_ID),
                error!(OrderbookError::WrongDerivation)
            );
        }
    }
}
