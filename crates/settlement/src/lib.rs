use std::collections::HashMap;

use exchange_risk::RiskManager;
use exchange_types::{
    Asset, ExchangeError, FeeConfig, OrderRole, SettlementResult, Trade, TradeId, TradeWithRoles,
};
use rust_decimal::Decimal;

pub struct Settlement {
    settled: HashSet<TradeId>,
    fee_config: FeeConfig,
    /// Accumulated fee revenue per asset.
    fee_revenue: HashMap<String, Decimal>,
}

use std::collections::HashSet;

impl Settlement {
    pub fn new() -> Self {
        Self {
            settled: HashSet::new(),
            fee_config: FeeConfig::default(),
            fee_revenue: HashMap::new(),
        }
    }

    pub fn with_fee_config(fee_config: FeeConfig) -> Self {
        Self {
            settled: HashSet::new(),
            fee_config,
            fee_revenue: HashMap::new(),
        }
    }

    pub fn fee_config(&self) -> &FeeConfig {
        &self.fee_config
    }

    /// Get accumulated fee revenue for a given asset (by display name).
    pub fn fee_revenue(&self, asset_name: &str) -> Decimal {
        self.fee_revenue.get(asset_name).copied().unwrap_or(Decimal::ZERO)
    }

    /// Settle a trade with fee calculation based on maker/taker roles.
    ///
    /// Fee model: fees are deducted from what each party receives.
    ///
    /// - Buyer receives base asset -> buyer fee is in base asset
    /// - Seller receives quote asset -> seller fee is in quote asset
    ///
    /// This ensures we never exceed the reserved amounts.
    pub fn settle<A: Asset>(
        &mut self,
        twr: &TradeWithRoles<A>,
        risk: &mut RiskManager<A>,
    ) -> Result<SettlementResult<A>, ExchangeError<A>> {
        let trade = &twr.trade;

        if !self.settled.insert(trade.id) {
            return Err(ExchangeError::DuplicateSettlement(trade.id));
        }

        let pair = &trade.pair;
        let notional = trade.price * trade.quantity;

        // Calculate fee rates based on maker/taker roles
        let buyer_fee_rate = match twr.buy_role {
            OrderRole::Maker => self.fee_config.maker_fee,
            OrderRole::Taker => self.fee_config.taker_fee,
        };
        let seller_fee_rate = match twr.sell_role {
            OrderRole::Maker => self.fee_config.maker_fee,
            OrderRole::Taker => self.fee_config.taker_fee,
        };

        // Buyer fee: deducted from base they receive (fee in base asset)
        let buyer_fee = trade.quantity * buyer_fee_rate;
        // Seller fee: deducted from quote they receive (fee in quote asset)
        let seller_fee = notional * seller_fee_rate;

        // Buyer side: debit full notional from reserved quote, credit base minus fee
        risk.debit_reserved(trade.buy_order_id, notional)?;
        let buyer_receives = trade.quantity - buyer_fee;
        risk.credit(trade.buyer_account_id, pair.base.clone(), buyer_receives);

        // Seller side: debit full quantity from reserved base, credit quote minus fee
        risk.debit_reserved(trade.sell_order_id, trade.quantity)?;
        let seller_receives = notional - seller_fee;
        risk.credit(trade.seller_account_id, pair.quote.clone(), seller_receives);

        // Track fee revenue by asset
        if buyer_fee > Decimal::ZERO {
            let asset_name = pair.base.to_string();
            *self.fee_revenue.entry(asset_name).or_insert(Decimal::ZERO) += buyer_fee;
        }
        if seller_fee > Decimal::ZERO {
            let asset_name = pair.quote.to_string();
            *self.fee_revenue.entry(asset_name).or_insert(Decimal::ZERO) += seller_fee;
        }

        Ok(SettlementResult {
            buyer_fee,
            buyer_fee_asset: pair.base.clone(),
            seller_fee,
            seller_fee_asset: pair.quote.clone(),
        })
    }

    /// Settle a trade without role information (assumes zero fees).
    /// Convenience method for backwards compatibility.
    pub fn settle_trade<A: Asset>(
        &mut self,
        trade: &Trade<A>,
        risk: &mut RiskManager<A>,
    ) -> Result<SettlementResult<A>, ExchangeError<A>> {
        let twr = TradeWithRoles {
            trade: trade.clone(),
            buy_role: OrderRole::Taker,
            sell_role: OrderRole::Maker,
        };
        self.settle(&twr, risk)
    }

    pub fn is_settled(&self, trade_id: TradeId) -> bool {
        self.settled.contains(&trade_id)
    }
}

impl Default for Settlement {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange_types::{DefaultAsset, Order, Side, Trade, TradingPair};
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;

    fn btc_usdt() -> TradingPair<DefaultAsset> {
        TradingPair::new(DefaultAsset::BTC, DefaultAsset::USDT)
    }

    fn setup_accounts(risk: &mut RiskManager<DefaultAsset>) {
        risk.deposit(1, DefaultAsset::USDT, dec!(100000)); // buyer
        risk.deposit(2, DefaultAsset::BTC, dec!(2.0)); // seller
    }

    fn make_twr(trade: Trade<DefaultAsset>) -> TradeWithRoles<DefaultAsset> {
        TradeWithRoles {
            trade,
            buy_role: OrderRole::Taker,
            sell_role: OrderRole::Maker,
        }
    }

    #[test]
    fn test_settle_full_trade() {
        let mut risk = RiskManager::new();
        let mut settlement = Settlement::new();
        setup_accounts(&mut risk);

        let buy_order =
            Order::new_limit(1, 1, btc_usdt(), Side::Buy, dec!(50000), dec!(1.0), 0);
        let sell_order =
            Order::new_limit(2, 2, btc_usdt(), Side::Sell, dec!(50000), dec!(1.0), 0);
        risk.check_and_reserve(&buy_order).unwrap();
        risk.check_and_reserve(&sell_order).unwrap();

        let trade = Trade {
            id: 1,
            pair: btc_usdt(),
            price: dec!(50000),
            quantity: dec!(1.0),
            buy_order_id: 1,
            sell_order_id: 2,
            buyer_account_id: 1,
            seller_account_id: 2,
            timestamp: 0,
        };

        let result = settlement.settle(&make_twr(trade), &mut risk).unwrap();
        assert_eq!(result.buyer_fee, Decimal::ZERO);
        assert_eq!(result.seller_fee, Decimal::ZERO);

        // Buyer: received 1 BTC, spent 50000 USDT
        let buyer_btc = risk.get_balance(1, &DefaultAsset::BTC);
        assert_eq!(buyer_btc.available, dec!(1.0));
        let buyer_usdt = risk.get_balance(1, &DefaultAsset::USDT);
        assert_eq!(buyer_usdt.available, dec!(50000));
        assert_eq!(buyer_usdt.reserved, Decimal::ZERO);

        // Seller: received 50000 USDT, spent 1 BTC
        let seller_usdt = risk.get_balance(2, &DefaultAsset::USDT);
        assert_eq!(seller_usdt.available, dec!(50000));
        let seller_btc = risk.get_balance(2, &DefaultAsset::BTC);
        assert_eq!(seller_btc.available, dec!(1.0));
        assert_eq!(seller_btc.reserved, Decimal::ZERO);
    }

    #[test]
    fn test_settle_partial_fill() {
        let mut risk = RiskManager::new();
        let mut settlement = Settlement::new();
        setup_accounts(&mut risk);

        let buy_order =
            Order::new_limit(1, 1, btc_usdt(), Side::Buy, dec!(50000), dec!(1.0), 0);
        let sell_order =
            Order::new_limit(2, 2, btc_usdt(), Side::Sell, dec!(50000), dec!(1.0), 0);
        risk.check_and_reserve(&buy_order).unwrap();
        risk.check_and_reserve(&sell_order).unwrap();

        let trade = Trade {
            id: 1,
            pair: btc_usdt(),
            price: dec!(50000),
            quantity: dec!(0.3),
            buy_order_id: 1,
            sell_order_id: 2,
            buyer_account_id: 1,
            seller_account_id: 2,
            timestamp: 0,
        };

        settlement.settle(&make_twr(trade), &mut risk).unwrap();

        // Buyer: got 0.3 BTC, spent 15000 USDT, 35000 still reserved
        let buyer_btc = risk.get_balance(1, &DefaultAsset::BTC);
        assert_eq!(buyer_btc.available, dec!(0.3));
        let buyer_usdt = risk.get_balance(1, &DefaultAsset::USDT);
        assert_eq!(buyer_usdt.available, dec!(50000));
        assert_eq!(buyer_usdt.reserved, dec!(35000));

        // Seller: got 15000 USDT, spent 0.3 BTC, 0.7 still reserved
        let seller_btc = risk.get_balance(2, &DefaultAsset::BTC);
        assert_eq!(seller_btc.available, dec!(1.0));
        assert_eq!(seller_btc.reserved, dec!(0.7));
    }

    #[test]
    fn test_double_settlement_prevented() {
        let mut risk = RiskManager::new();
        let mut settlement = Settlement::new();
        setup_accounts(&mut risk);

        let buy_order =
            Order::new_limit(1, 1, btc_usdt(), Side::Buy, dec!(50000), dec!(1.0), 0);
        let sell_order =
            Order::new_limit(2, 2, btc_usdt(), Side::Sell, dec!(50000), dec!(1.0), 0);
        risk.check_and_reserve(&buy_order).unwrap();
        risk.check_and_reserve(&sell_order).unwrap();

        let trade = Trade {
            id: 1,
            pair: btc_usdt(),
            price: dec!(50000),
            quantity: dec!(1.0),
            buy_order_id: 1,
            sell_order_id: 2,
            buyer_account_id: 1,
            seller_account_id: 2,
            timestamp: 0,
        };

        settlement.settle(&make_twr(trade.clone()), &mut risk).unwrap();
        let err = settlement.settle(&make_twr(trade), &mut risk).unwrap_err();
        assert_eq!(err, ExchangeError::DuplicateSettlement(1));
    }

    #[test]
    fn test_is_settled() {
        let settlement = Settlement::new();
        assert!(!settlement.is_settled(1));
    }

    #[test]
    fn test_settle_with_fees() {
        let mut risk: RiskManager<DefaultAsset> = RiskManager::new();
        risk.deposit(1, DefaultAsset::USDT, dec!(100000));
        risk.deposit(2, DefaultAsset::BTC, dec!(2.0));

        let fee_config = FeeConfig {
            maker_fee: dec!(0.001), // 0.1%
            taker_fee: dec!(0.002), // 0.2%
        };
        let mut settlement = Settlement::with_fee_config(fee_config);

        let buy_order =
            Order::new_limit(1, 1, btc_usdt(), Side::Buy, dec!(50000), dec!(1.0), 0);
        let sell_order =
            Order::new_limit(2, 2, btc_usdt(), Side::Sell, dec!(50000), dec!(1.0), 0);
        risk.check_and_reserve(&buy_order).unwrap();
        risk.check_and_reserve(&sell_order).unwrap();

        let trade = Trade {
            id: 1,
            pair: btc_usdt(),
            price: dec!(50000),
            quantity: dec!(1.0),
            buy_order_id: 1,
            sell_order_id: 2,
            buyer_account_id: 1,
            seller_account_id: 2,
            timestamp: 0,
        };

        // Buyer is taker (0.2%), seller is maker (0.1%)
        let twr = TradeWithRoles {
            trade,
            buy_role: OrderRole::Taker,
            sell_role: OrderRole::Maker,
        };

        let result = settlement.settle(&twr, &mut risk).unwrap();

        // Buyer fee (taker, 0.2%): 1.0 * 0.002 = 0.002 BTC (from base received)
        // Seller fee (maker, 0.1%): 50000 * 0.001 = 50 USDT (from quote received)
        assert_eq!(result.buyer_fee, dec!(0.002));
        assert_eq!(result.buyer_fee_asset, DefaultAsset::BTC);
        assert_eq!(result.seller_fee, dec!(50));
        assert_eq!(result.seller_fee_asset, DefaultAsset::USDT);

        // Buyer: paid 50000 USDT from reserved, received 1.0 - 0.002 = 0.998 BTC
        let buyer_btc = risk.get_balance(1, &DefaultAsset::BTC);
        assert_eq!(buyer_btc.available, dec!(0.998));
        let buyer_usdt = risk.get_balance(1, &DefaultAsset::USDT);
        assert_eq!(buyer_usdt.available, dec!(50000));
        assert_eq!(buyer_usdt.reserved, Decimal::ZERO);

        // Seller: paid 1.0 BTC from reserved, received 50000 - 50 = 49950 USDT
        let seller_usdt = risk.get_balance(2, &DefaultAsset::USDT);
        assert_eq!(seller_usdt.available, dec!(49950));
        let seller_btc = risk.get_balance(2, &DefaultAsset::BTC);
        assert_eq!(seller_btc.available, dec!(1.0));
        assert_eq!(seller_btc.reserved, Decimal::ZERO);

        // Fee revenue
        assert_eq!(settlement.fee_revenue("BTC"), dec!(0.002));
        assert_eq!(settlement.fee_revenue("USDT"), dec!(50));
    }
}
