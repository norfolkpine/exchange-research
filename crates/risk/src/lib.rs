use std::collections::HashMap;

use exchange_types::{
    AccountId, Asset, ExchangeError, Order, OrderId, OrderType, Side,
};
use rust_decimal::Decimal;

#[derive(Debug, Clone)]
pub struct Balance {
    pub available: Decimal,
    pub reserved: Decimal,
}

impl Balance {
    pub fn total(&self) -> Decimal {
        self.available + self.reserved
    }
}

impl Default for Balance {
    fn default() -> Self {
        Self {
            available: Decimal::ZERO,
            reserved: Decimal::ZERO,
        }
    }
}

pub struct RiskManager<A: Asset> {
    /// account_id -> asset -> balance
    balances: HashMap<AccountId, HashMap<A, Balance>>,
    /// order_id -> (account_id, asset, reserved_amount) for releasing on cancel
    reservations: HashMap<OrderId, (AccountId, A, Decimal)>,
    /// Minimum order size in base asset
    pub min_order_size: Decimal,
    /// Maximum order size in base asset
    pub max_order_size: Decimal,
}

impl<A: Asset> RiskManager<A> {
    pub fn new() -> Self {
        Self {
            balances: HashMap::new(),
            reservations: HashMap::new(),
            min_order_size: Decimal::new(1, 8), // 0.00000001
            max_order_size: Decimal::new(1000, 0),
        }
    }

    pub fn create_account(&mut self, account_id: AccountId) {
        self.balances.entry(account_id).or_default();
    }

    pub fn deposit(&mut self, account_id: AccountId, asset: A, amount: Decimal) {
        let account = self.balances.entry(account_id).or_default();
        let balance = account.entry(asset).or_default();
        balance.available += amount;
    }

    pub fn get_balance(&self, account_id: AccountId, asset: &A) -> Balance {
        self.balances
            .get(&account_id)
            .and_then(|a| a.get(asset))
            .cloned()
            .unwrap_or_default()
    }

    pub fn get_all_balances(&self, account_id: AccountId) -> HashMap<A, Balance> {
        self.balances.get(&account_id).cloned().unwrap_or_default()
    }

    /// Pre-trade check: validate order and reserve funds.
    pub fn check_and_reserve(&mut self, order: &Order<A>) -> Result<(), ExchangeError<A>> {
        self.validate_order_size(order)?;

        let (asset, amount) = self.required_reserve(order)?;

        let balance = self
            .balances
            .get_mut(&order.account_id)
            .and_then(|a| a.get_mut(&asset))
            .ok_or_else(|| ExchangeError::InsufficientBalance {
                asset: asset.clone(),
                required: amount,
                available: Decimal::ZERO,
            })?;

        if balance.available < amount {
            return Err(ExchangeError::InsufficientBalance {
                asset: asset.clone(),
                required: amount,
                available: balance.available,
            });
        }

        balance.available -= amount;
        balance.reserved += amount;
        self.reservations
            .insert(order.id, (order.account_id, asset, amount));

        Ok(())
    }

    /// Release reserved funds when an order is cancelled.
    pub fn release_reservation(&mut self, order_id: OrderId) -> Result<(), ExchangeError<A>> {
        let (account_id, asset, amount) = self
            .reservations
            .remove(&order_id)
            .ok_or(ExchangeError::OrderNotFound(order_id))?;

        if let Some(balance) = self
            .balances
            .get_mut(&account_id)
            .and_then(|a| a.get_mut(&asset))
        {
            balance.reserved -= amount;
            balance.available += amount;
        }

        Ok(())
    }

    /// Debit reserved funds after a trade fills (partially or fully).
    pub fn debit_reserved(
        &mut self,
        order_id: OrderId,
        amount: Decimal,
    ) -> Result<(), ExchangeError<A>> {
        let (account_id, asset, reserved) = self
            .reservations
            .get_mut(&order_id)
            .ok_or(ExchangeError::OrderNotFound(order_id))?;

        let account_id = *account_id;
        let asset = asset.clone();

        if amount > *reserved {
            return Err(ExchangeError::InvalidOrder(format!(
                "debit {amount} exceeds reservation {reserved}"
            )));
        }

        *reserved -= amount;

        if let Some(balance) = self
            .balances
            .get_mut(&account_id)
            .and_then(|a| a.get_mut(&asset))
        {
            balance.reserved -= amount;
        }

        // Clean up if fully consumed
        if self
            .reservations
            .get(&order_id)
            .is_some_and(|(_, _, r)| *r == Decimal::ZERO)
        {
            self.reservations.remove(&order_id);
        }

        Ok(())
    }

    /// Credit an asset to an account's available balance.
    pub fn credit(&mut self, account_id: AccountId, asset: A, amount: Decimal) {
        let account = self.balances.entry(account_id).or_default();
        let balance = account.entry(asset).or_default();
        balance.available += amount;
    }

    /// Check for self-trade: would this order trade against itself?
    pub fn check_self_trade(
        &self,
        order: &Order<A>,
        counterparty_account_id: AccountId,
    ) -> Result<(), ExchangeError<A>> {
        if order.account_id == counterparty_account_id {
            return Err(ExchangeError::SelfTrade {
                account_id: order.account_id,
            });
        }
        Ok(())
    }

    fn validate_order_size(&self, order: &Order<A>) -> Result<(), ExchangeError<A>> {
        if order.quantity < self.min_order_size {
            return Err(ExchangeError::InvalidOrder(format!(
                "quantity {} below minimum {}",
                order.quantity, self.min_order_size
            )));
        }
        if order.quantity > self.max_order_size {
            return Err(ExchangeError::InvalidOrder(format!(
                "quantity {} above maximum {}",
                order.quantity, self.max_order_size
            )));
        }
        Ok(())
    }

    /// Determine which asset and how much needs to be reserved for an order.
    fn required_reserve(&self, order: &Order<A>) -> Result<(A, Decimal), ExchangeError<A>> {
        let pair = &order.pair;

        match order.side {
            Side::Buy => {
                // Buyer needs quote asset reserved
                match order.order_type {
                    OrderType::Limit => {
                        let price = order.price.ok_or_else(|| ExchangeError::InvalidOrder("limit order missing price".into()))?;
                        let amount = price * order.quantity;
                        Ok((pair.quote.clone(), amount))
                    }
                    OrderType::Market => {
                        // Market buy requires max_notional
                        let max_notional = order.max_notional.ok_or_else(|| {
                            ExchangeError::InvalidOrder(
                                "market buy order requires max_notional".into(),
                            )
                        })?;
                        Ok((pair.quote.clone(), max_notional))
                    }
                }
            }
            Side::Sell => {
                // Seller needs base asset reserved
                Ok((pair.base.clone(), order.quantity))
            }
        }
    }
}

impl<A: Asset> Default for RiskManager<A> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange_types::{DefaultAsset, Order, Side, TradingPair};
    use rust_decimal_macros::dec;

    fn btc_usdt() -> TradingPair<DefaultAsset> {
        TradingPair::new(DefaultAsset::BTC, DefaultAsset::USDT)
    }

    #[test]
    fn test_deposit_and_balance() {
        let mut rm = RiskManager::new();
        rm.create_account(1);
        rm.deposit(1, DefaultAsset::USDT, dec!(100000));

        let bal = rm.get_balance(1, &DefaultAsset::USDT);
        assert_eq!(bal.available, dec!(100000));
        assert_eq!(bal.reserved, Decimal::ZERO);
        assert_eq!(bal.total(), dec!(100000));
    }

    #[test]
    fn test_reserve_limit_buy() {
        let mut rm = RiskManager::new();
        rm.deposit(1, DefaultAsset::USDT, dec!(100000));

        let order = Order::new_limit(1, 1, btc_usdt(), Side::Buy, dec!(50000), dec!(1.0), 0);
        rm.check_and_reserve(&order).unwrap();

        let bal = rm.get_balance(1, &DefaultAsset::USDT);
        assert_eq!(bal.available, dec!(50000));
        assert_eq!(bal.reserved, dec!(50000));
    }

    #[test]
    fn test_reserve_limit_sell() {
        let mut rm = RiskManager::new();
        rm.deposit(1, DefaultAsset::BTC, dec!(2.0));

        let order = Order::new_limit(1, 1, btc_usdt(), Side::Sell, dec!(50000), dec!(1.0), 0);
        rm.check_and_reserve(&order).unwrap();

        let bal = rm.get_balance(1, &DefaultAsset::BTC);
        assert_eq!(bal.available, dec!(1.0));
        assert_eq!(bal.reserved, dec!(1.0));
    }

    #[test]
    fn test_insufficient_balance() {
        let mut rm = RiskManager::new();
        rm.deposit(1, DefaultAsset::USDT, dec!(10000));

        let order = Order::new_limit(1, 1, btc_usdt(), Side::Buy, dec!(50000), dec!(1.0), 0);
        let err = rm.check_and_reserve(&order).unwrap_err();
        assert!(matches!(err, ExchangeError::InsufficientBalance { .. }));
    }

    #[test]
    fn test_release_on_cancel() {
        let mut rm = RiskManager::new();
        rm.deposit(1, DefaultAsset::USDT, dec!(100000));

        let order = Order::new_limit(1, 1, btc_usdt(), Side::Buy, dec!(50000), dec!(1.0), 0);
        rm.check_and_reserve(&order).unwrap();
        rm.release_reservation(1).unwrap();

        let bal = rm.get_balance(1, &DefaultAsset::USDT);
        assert_eq!(bal.available, dec!(100000));
        assert_eq!(bal.reserved, Decimal::ZERO);
    }

    #[test]
    fn test_debit_reserved() {
        let mut rm = RiskManager::new();
        rm.deposit(1, DefaultAsset::USDT, dec!(100000));

        let order = Order::new_limit(1, 1, btc_usdt(), Side::Buy, dec!(50000), dec!(1.0), 0);
        rm.check_and_reserve(&order).unwrap();

        // Partial debit (partial fill)
        rm.debit_reserved(1, dec!(25000)).unwrap();
        let bal = rm.get_balance(1, &DefaultAsset::USDT);
        assert_eq!(bal.reserved, dec!(25000));
        assert_eq!(bal.available, dec!(50000));
    }

    #[test]
    fn test_market_buy_requires_max_notional() {
        let mut rm: RiskManager<DefaultAsset> = RiskManager::new();
        rm.deposit(1, DefaultAsset::USDT, dec!(100000));

        let order = Order::new_market(1, 1, btc_usdt(), Side::Buy, dec!(1.0), 0, None);
        let err = rm.check_and_reserve(&order).unwrap_err();
        assert!(matches!(err, ExchangeError::InvalidOrder(_)));
    }

    #[test]
    fn test_market_buy_with_max_notional() {
        let mut rm = RiskManager::new();
        rm.deposit(1, DefaultAsset::USDT, dec!(100000));

        let order =
            Order::new_market(1, 1, btc_usdt(), Side::Buy, dec!(1.0), 0, Some(dec!(60000)));
        rm.check_and_reserve(&order).unwrap();

        let bal = rm.get_balance(1, &DefaultAsset::USDT);
        assert_eq!(bal.available, dec!(40000));
        assert_eq!(bal.reserved, dec!(60000));
    }

    #[test]
    fn test_self_trade_prevention() {
        let rm: RiskManager<DefaultAsset> = RiskManager::new();
        let order = Order::new_limit(1, 1, btc_usdt(), Side::Buy, dec!(50000), dec!(1.0), 0);
        let err = rm.check_self_trade(&order, 1).unwrap_err();
        assert!(matches!(err, ExchangeError::SelfTrade { account_id: 1 }));

        // Different account is fine
        rm.check_self_trade(&order, 2).unwrap();
    }

    #[test]
    fn test_order_size_limits() {
        let mut rm = RiskManager::new();
        rm.deposit(1, DefaultAsset::USDT, dec!(999999999));

        // Too small
        let order = Order::new_limit(
            1,
            1,
            btc_usdt(),
            Side::Buy,
            dec!(50000),
            dec!(0.000000001),
            0,
        );
        assert!(rm.check_and_reserve(&order).is_err());

        // Too large
        let order =
            Order::new_limit(2, 1, btc_usdt(), Side::Buy, dec!(50000), dec!(1001), 0);
        assert!(rm.check_and_reserve(&order).is_err());

        // Just right
        let order = Order::new_limit(3, 1, btc_usdt(), Side::Buy, dec!(1), dec!(1.0), 0);
        rm.check_and_reserve(&order).unwrap();
    }

    #[test]
    fn test_credit() {
        let mut rm: RiskManager<DefaultAsset> = RiskManager::new();
        rm.create_account(1);
        rm.credit(1, DefaultAsset::BTC, dec!(0.5));

        let bal = rm.get_balance(1, &DefaultAsset::BTC);
        assert_eq!(bal.available, dec!(0.5));
    }
}
