use rust_decimal::Decimal;
use std::fmt;
use std::hash::Hash;

pub type OrderId = u64;
pub type AccountId = u64;
pub type TradeId = u64;

/// Trait that any asset type must implement to be used in the exchange.
/// Consumers define their own asset types by implementing this trait.
pub trait Asset: Clone + Eq + Hash + fmt::Display + fmt::Debug + Send + Sync + 'static {}

/// Default asset set for reference and testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DefaultAsset {
    BTC,
    ETH,
    USDT,
}

impl fmt::Display for DefaultAsset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DefaultAsset::BTC => write!(f, "BTC"),
            DefaultAsset::ETH => write!(f, "ETH"),
            DefaultAsset::USDT => write!(f, "USDT"),
        }
    }
}

impl Asset for DefaultAsset {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    Buy,
    Sell,
}

impl fmt::Display for Side {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Side::Buy => write!(f, "Buy"),
            Side::Sell => write!(f, "Sell"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderType {
    Limit,
    Market,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderStatus {
    New,
    PartiallyFilled,
    Filled,
    Cancelled,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TradingPair<A: Asset> {
    pub base: A,
    pub quote: A,
}

impl<A: Asset> TradingPair<A> {
    pub fn new(base: A, quote: A) -> Self {
        Self { base, quote }
    }
}

impl<A: Asset> Copy for TradingPair<A> where A: Copy {}

impl<A: Asset> fmt::Display for TradingPair<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.base, self.quote)
    }
}

#[derive(Debug, Clone)]
pub struct Order<A: Asset> {
    pub id: OrderId,
    pub account_id: AccountId,
    pub pair: TradingPair<A>,
    pub side: Side,
    pub order_type: OrderType,
    pub price: Option<Decimal>,
    pub quantity: Decimal,
    pub filled_quantity: Decimal,
    pub status: OrderStatus,
    pub timestamp: u64,
    /// Maximum notional value for market buy orders (price * quantity cap).
    /// Required for market buy orders to bound how much quote asset is needed.
    pub max_notional: Option<Decimal>,
}

impl<A: Asset> Order<A> {
    pub fn remaining_quantity(&self) -> Decimal {
        self.quantity - self.filled_quantity
    }

    pub fn new_limit(
        id: OrderId,
        account_id: AccountId,
        pair: TradingPair<A>,
        side: Side,
        price: Decimal,
        quantity: Decimal,
        timestamp: u64,
    ) -> Self {
        Self {
            id,
            account_id,
            pair,
            side,
            order_type: OrderType::Limit,
            price: Some(price),
            quantity,
            filled_quantity: Decimal::ZERO,
            status: OrderStatus::New,
            timestamp,
            max_notional: None,
        }
    }

    pub fn new_market(
        id: OrderId,
        account_id: AccountId,
        pair: TradingPair<A>,
        side: Side,
        quantity: Decimal,
        timestamp: u64,
        max_notional: Option<Decimal>,
    ) -> Self {
        Self {
            id,
            account_id,
            pair,
            side,
            order_type: OrderType::Market,
            price: None,
            quantity,
            filled_quantity: Decimal::ZERO,
            status: OrderStatus::New,
            timestamp,
            max_notional,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Trade<A: Asset> {
    pub id: TradeId,
    pub pair: TradingPair<A>,
    pub price: Decimal,
    pub quantity: Decimal,
    pub buy_order_id: OrderId,
    pub sell_order_id: OrderId,
    pub buyer_account_id: AccountId,
    pub seller_account_id: AccountId,
    pub timestamp: u64,
}

#[derive(Debug, Clone)]
pub enum ExchangeError<A: Asset> {
    InsufficientBalance {
        asset: A,
        required: Decimal,
        available: Decimal,
    },
    OrderNotFound(OrderId),
    InvalidOrder(String),
    InvalidPair(TradingPair<A>),
    SelfTrade {
        account_id: AccountId,
    },
    DuplicateSettlement(TradeId),
    AccountNotFound(AccountId),
    InternalError(String),
}

impl<A: Asset> PartialEq for ExchangeError<A> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                ExchangeError::InsufficientBalance {
                    asset: a1,
                    required: r1,
                    available: v1,
                },
                ExchangeError::InsufficientBalance {
                    asset: a2,
                    required: r2,
                    available: v2,
                },
            ) => a1 == a2 && r1 == r2 && v1 == v2,
            (ExchangeError::OrderNotFound(a), ExchangeError::OrderNotFound(b)) => a == b,
            (ExchangeError::InvalidOrder(a), ExchangeError::InvalidOrder(b)) => a == b,
            (ExchangeError::InvalidPair(a), ExchangeError::InvalidPair(b)) => a == b,
            (
                ExchangeError::SelfTrade { account_id: a },
                ExchangeError::SelfTrade { account_id: b },
            ) => a == b,
            (ExchangeError::DuplicateSettlement(a), ExchangeError::DuplicateSettlement(b)) => {
                a == b
            }
            (ExchangeError::AccountNotFound(a), ExchangeError::AccountNotFound(b)) => a == b,
            (ExchangeError::InternalError(a), ExchangeError::InternalError(b)) => a == b,
            _ => false,
        }
    }
}

impl<A: Asset> Eq for ExchangeError<A> {}

impl<A: Asset> fmt::Display for ExchangeError<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExchangeError::InsufficientBalance {
                asset,
                required,
                available,
            } => {
                write!(
                    f,
                    "insufficient {asset} balance: need {required}, have {available}"
                )
            }
            ExchangeError::OrderNotFound(id) => write!(f, "order {id} not found"),
            ExchangeError::InvalidOrder(msg) => write!(f, "invalid order: {msg}"),
            ExchangeError::InvalidPair(pair) => write!(f, "invalid trading pair: {pair}"),
            ExchangeError::SelfTrade { account_id } => {
                write!(f, "self-trade prevented for account {account_id}")
            }
            ExchangeError::DuplicateSettlement(id) => {
                write!(f, "trade {id} already settled")
            }
            ExchangeError::AccountNotFound(id) => write!(f, "account {id} not found"),
            ExchangeError::InternalError(msg) => write!(f, "internal error: {msg}"),
        }
    }
}

impl<A: Asset> std::error::Error for ExchangeError<A> {}

/// Fee configuration for maker/taker fees.
/// Fees are expressed as decimal fractions (e.g., 0.001 = 0.1%).
#[derive(Debug, Clone)]
pub struct FeeConfig {
    /// Fee rate for maker (resting) orders.
    pub maker_fee: Decimal,
    /// Fee rate for taker (aggressor) orders.
    pub taker_fee: Decimal,
}

impl Default for FeeConfig {
    fn default() -> Self {
        Self {
            maker_fee: Decimal::ZERO,
            taker_fee: Decimal::ZERO,
        }
    }
}

/// Result of settling a trade, including fee information.
/// Fees are deducted from what each party receives:
/// - Buyer fee is in base asset (deducted from base they receive)
/// - Seller fee is in quote asset (deducted from quote they receive)
#[derive(Debug, Clone)]
pub struct SettlementResult<A: Asset> {
    /// Fee charged to the buyer, in base asset.
    pub buyer_fee: Decimal,
    /// Asset the buyer fee was charged in (base).
    pub buyer_fee_asset: A,
    /// Fee charged to the seller, in quote asset.
    pub seller_fee: Decimal,
    /// Asset the seller fee was charged in (quote).
    pub seller_fee_asset: A,
}

/// Indicates whether an order was the maker or taker in a trade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderRole {
    Maker,
    Taker,
}

/// Extended trade information that includes maker/taker roles.
#[derive(Debug, Clone)]
pub struct TradeWithRoles<A: Asset> {
    pub trade: Trade<A>,
    /// Role of the buy order in this trade.
    pub buy_role: OrderRole,
    /// Role of the sell order in this trade.
    pub sell_role: OrderRole,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn test_decimal_arithmetic() {
        let price = dec!(50000.50);
        let quantity = dec!(0.001);
        let notional = price * quantity;
        assert_eq!(notional, dec!(50.00050));
    }

    #[test]
    fn test_decimal_no_floating_point_error() {
        let a = dec!(0.1);
        let b = dec!(0.2);
        assert_eq!(a + b, dec!(0.3));
    }

    #[test]
    fn test_trading_pair_equality() {
        let pair1 = TradingPair::new(DefaultAsset::BTC, DefaultAsset::USDT);
        let pair2 = TradingPair::new(DefaultAsset::BTC, DefaultAsset::USDT);
        let pair3 = TradingPair::new(DefaultAsset::ETH, DefaultAsset::USDT);
        assert_eq!(pair1, pair2);
        assert_ne!(pair1, pair3);
    }

    #[test]
    fn test_trading_pair_display() {
        let pair = TradingPair::new(DefaultAsset::BTC, DefaultAsset::USDT);
        assert_eq!(pair.to_string(), "BTC/USDT");
    }

    #[test]
    fn test_order_remaining_quantity() {
        let pair = TradingPair::new(DefaultAsset::BTC, DefaultAsset::USDT);
        let mut order = Order::new_limit(1, 100, pair, Side::Buy, dec!(50000), dec!(1.0), 0);
        assert_eq!(order.remaining_quantity(), dec!(1.0));

        order.filled_quantity = dec!(0.3);
        assert_eq!(order.remaining_quantity(), dec!(0.7));

        order.filled_quantity = dec!(1.0);
        assert_eq!(order.remaining_quantity(), dec!(0.0));
    }

    #[test]
    fn test_order_constructors() {
        let pair = TradingPair::new(DefaultAsset::BTC, DefaultAsset::USDT);

        let limit = Order::new_limit(1, 100, pair, Side::Buy, dec!(50000), dec!(1.0), 42);
        assert_eq!(limit.order_type, OrderType::Limit);
        assert_eq!(limit.price, Some(dec!(50000)));
        assert_eq!(limit.status, OrderStatus::New);
        assert_eq!(limit.timestamp, 42);

        let market = Order::new_market(2, 100, pair, Side::Sell, dec!(0.5), 43, None);
        assert_eq!(market.order_type, OrderType::Market);
        assert_eq!(market.price, None);
    }

    #[test]
    fn test_exchange_error_display() {
        let err: ExchangeError<DefaultAsset> = ExchangeError::InsufficientBalance {
            asset: DefaultAsset::USDT,
            required: dec!(50000),
            available: dec!(100),
        };
        assert!(err.to_string().contains("insufficient USDT balance"));
    }

    #[test]
    fn test_side_display() {
        assert_eq!(Side::Buy.to_string(), "Buy");
        assert_eq!(Side::Sell.to_string(), "Sell");
    }
}
