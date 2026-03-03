use exchange_core::{Exchange, ExchangeConfig, ExchangeEvent, NewOrder};
use exchange_storage::InMemoryStorage;
use exchange_types::{
    DefaultAsset, ExchangeError, FeeConfig, OrderStatus, OrderType, Side, TradingPair,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use std::sync::Arc;

type TestExchange = Exchange<DefaultAsset, InMemoryStorage<DefaultAsset>>;

fn btc_usdt() -> TradingPair<DefaultAsset> {
    TradingPair::new(DefaultAsset::BTC, DefaultAsset::USDT)
}

fn eth_usdt() -> TradingPair<DefaultAsset> {
    TradingPair::new(DefaultAsset::ETH, DefaultAsset::USDT)
}

fn default_exchange() -> TestExchange {
    Exchange::new(ExchangeConfig::default(), InMemoryStorage::new())
}

fn exchange_with_fees() -> TestExchange {
    let config = ExchangeConfig {
        fee_config: FeeConfig {
            maker_fee: dec!(0.001),
            taker_fee: dec!(0.002),
        },
        ..Default::default()
    };
    Exchange::new(config, InMemoryStorage::new())
}

fn limit_buy(
    account_id: u64,
    pair: TradingPair<DefaultAsset>,
    price: Decimal,
    quantity: Decimal,
) -> NewOrder<DefaultAsset> {
    NewOrder {
        account_id,
        pair,
        side: Side::Buy,
        order_type: OrderType::Limit,
        price: Some(price),
        quantity,
        max_notional: None,
    }
}

fn limit_sell(
    account_id: u64,
    pair: TradingPair<DefaultAsset>,
    price: Decimal,
    quantity: Decimal,
) -> NewOrder<DefaultAsset> {
    NewOrder {
        account_id,
        pair,
        side: Side::Sell,
        order_type: OrderType::Limit,
        price: Some(price),
        quantity,
        max_notional: None,
    }
}

// ===== Multi-account trading scenarios =====

#[tokio::test]
async fn test_three_way_trading() {
    let exchange = default_exchange();

    let alice = exchange.create_account().await.unwrap();
    let bob = exchange.create_account().await.unwrap();
    let charlie = exchange.create_account().await.unwrap();

    // Fund accounts
    exchange.deposit(alice, DefaultAsset::USDT, dec!(200000)).unwrap();
    exchange.deposit(bob, DefaultAsset::BTC, dec!(5.0)).unwrap();
    exchange.deposit(charlie, DefaultAsset::USDT, dec!(100000)).unwrap();

    // Bob sells 2 BTC at 50000
    exchange.submit_order(limit_sell(bob, btc_usdt(), dec!(50000), dec!(2.0))).await.unwrap();

    // Alice buys 1 BTC at 50000
    let r1 = exchange.submit_order(limit_buy(alice, btc_usdt(), dec!(50000), dec!(1.0))).await.unwrap();
    assert_eq!(r1.status, OrderStatus::Filled);
    assert_eq!(r1.trades.len(), 1);

    // Charlie buys 0.5 BTC at 50000
    let r2 = exchange.submit_order(limit_buy(charlie, btc_usdt(), dec!(50000), dec!(0.5))).await.unwrap();
    assert_eq!(r2.status, OrderStatus::Filled);

    // Verify balances
    assert_eq!(exchange.get_balance(alice, &DefaultAsset::BTC).unwrap().available, dec!(1.0));
    assert_eq!(exchange.get_balance(charlie, &DefaultAsset::BTC).unwrap().available, dec!(0.5));
    assert_eq!(exchange.get_balance(bob, &DefaultAsset::USDT).unwrap().available, dec!(75000));
    assert_eq!(exchange.get_balance(bob, &DefaultAsset::BTC).unwrap().reserved, dec!(0.5));

    // 0.5 BTC still resting on Bob's ask
    let snapshot = exchange.order_book(&btc_usdt()).unwrap();
    assert_eq!(snapshot.asks.len(), 1);
    assert_eq!(snapshot.asks[0].1, dec!(0.5));
}

#[tokio::test]
async fn test_multi_pair_trading() {
    let exchange = default_exchange();

    let alice = exchange.create_account().await.unwrap();
    let bob = exchange.create_account().await.unwrap();

    exchange.deposit(alice, DefaultAsset::USDT, dec!(500000)).unwrap();
    exchange.deposit(bob, DefaultAsset::BTC, dec!(5.0)).unwrap();
    exchange.deposit(bob, DefaultAsset::ETH, dec!(100.0)).unwrap();

    // Trade BTC/USDT
    exchange.submit_order(limit_sell(bob, btc_usdt(), dec!(50000), dec!(1.0))).await.unwrap();
    let r1 = exchange.submit_order(limit_buy(alice, btc_usdt(), dec!(50000), dec!(1.0))).await.unwrap();
    assert_eq!(r1.status, OrderStatus::Filled);

    // Trade ETH/USDT
    exchange.submit_order(limit_sell(bob, eth_usdt(), dec!(3000), dec!(10.0))).await.unwrap();
    let r2 = exchange.submit_order(limit_buy(alice, eth_usdt(), dec!(3000), dec!(5.0))).await.unwrap();
    assert_eq!(r2.status, OrderStatus::Filled);

    // Verify independent books
    let btc_book = exchange.order_book(&btc_usdt()).unwrap();
    assert!(btc_book.asks.is_empty());

    let eth_book = exchange.order_book(&eth_usdt()).unwrap();
    assert_eq!(eth_book.asks.len(), 1);
    assert_eq!(eth_book.asks[0].1, dec!(5.0));

    // Verify balances
    assert_eq!(exchange.get_balance(alice, &DefaultAsset::BTC).unwrap().available, dec!(1.0));
    assert_eq!(exchange.get_balance(alice, &DefaultAsset::ETH).unwrap().available, dec!(5.0));
}

// ===== Fee calculation verification =====

#[tokio::test]
async fn test_fee_calculation_maker_taker() {
    let exchange = exchange_with_fees();

    let maker = exchange.create_account().await.unwrap();
    let taker = exchange.create_account().await.unwrap();

    exchange.deposit(maker, DefaultAsset::BTC, dec!(10.0)).unwrap();
    exchange.deposit(taker, DefaultAsset::USDT, dec!(500000)).unwrap();

    exchange.submit_order(limit_sell(maker, btc_usdt(), dec!(50000), dec!(2.0))).await.unwrap();
    let result = exchange.submit_order(limit_buy(taker, btc_usdt(), dec!(50000), dec!(2.0))).await.unwrap();

    assert_eq!(result.settlements.len(), 1);
    let settlement = &result.settlements[0];

    assert_eq!(settlement.buyer_fee, dec!(0.004));
    assert_eq!(settlement.seller_fee, dec!(100));

    assert_eq!(exchange.get_balance(taker, &DefaultAsset::BTC).unwrap().available, dec!(1.996));
    assert_eq!(exchange.get_balance(maker, &DefaultAsset::USDT).unwrap().available, dec!(99900));

    assert_eq!(exchange.fee_revenue("BTC").unwrap(), dec!(0.004));
    assert_eq!(exchange.fee_revenue("USDT").unwrap(), dec!(100));
}

#[tokio::test]
async fn test_fees_on_partial_fill() {
    let exchange = exchange_with_fees();

    let maker = exchange.create_account().await.unwrap();
    let taker = exchange.create_account().await.unwrap();

    exchange.deposit(maker, DefaultAsset::BTC, dec!(10.0)).unwrap();
    exchange.deposit(taker, DefaultAsset::USDT, dec!(500000)).unwrap();

    exchange.submit_order(limit_sell(maker, btc_usdt(), dec!(50000), dec!(1.0))).await.unwrap();
    let result = exchange.submit_order(limit_buy(taker, btc_usdt(), dec!(50000), dec!(3.0))).await.unwrap();

    assert_eq!(result.status, OrderStatus::PartiallyFilled);
    assert_eq!(result.trades.len(), 1);
    assert_eq!(result.trades[0].quantity, dec!(1.0));

    assert_eq!(result.settlements[0].buyer_fee, dec!(0.002));
    assert_eq!(result.settlements[0].seller_fee, dec!(50));
}

#[tokio::test]
async fn test_zero_fees_by_default() {
    let exchange = default_exchange();

    let buyer = exchange.create_account().await.unwrap();
    let seller = exchange.create_account().await.unwrap();

    exchange.deposit(buyer, DefaultAsset::USDT, dec!(100000)).unwrap();
    exchange.deposit(seller, DefaultAsset::BTC, dec!(2.0)).unwrap();

    exchange.submit_order(limit_sell(seller, btc_usdt(), dec!(50000), dec!(1.0))).await.unwrap();
    let result = exchange.submit_order(limit_buy(buyer, btc_usdt(), dec!(50000), dec!(1.0))).await.unwrap();

    assert_eq!(result.settlements[0].buyer_fee, Decimal::ZERO);
    assert_eq!(result.settlements[0].seller_fee, Decimal::ZERO);

    assert_eq!(exchange.get_balance(buyer, &DefaultAsset::BTC).unwrap().available, dec!(1.0));
    assert_eq!(exchange.get_balance(seller, &DefaultAsset::USDT).unwrap().available, dec!(50000));
}

// ===== Concurrent order submission (verify per-pair locking) =====

#[tokio::test]
async fn test_concurrent_orders_different_pairs() {
    let exchange = Arc::new(default_exchange());

    let alice = exchange.create_account().await.unwrap();
    let bob = exchange.create_account().await.unwrap();
    exchange.deposit(alice, DefaultAsset::USDT, dec!(500000)).unwrap();
    exchange.deposit(bob, DefaultAsset::BTC, dec!(5.0)).unwrap();
    exchange.deposit(bob, DefaultAsset::ETH, dec!(100.0)).unwrap();

    exchange.submit_order(limit_sell(bob, btc_usdt(), dec!(50000), dec!(1.0))).await.unwrap();
    exchange.submit_order(limit_sell(bob, eth_usdt(), dec!(3000), dec!(10.0))).await.unwrap();

    let ex1 = Arc::clone(&exchange);
    let h1 = tokio::spawn(async move {
        ex1.submit_order(limit_buy(alice, btc_usdt(), dec!(50000), dec!(1.0))).await
    });

    let ex2 = Arc::clone(&exchange);
    let h2 = tokio::spawn(async move {
        ex2.submit_order(limit_buy(alice, eth_usdt(), dec!(3000), dec!(5.0))).await
    });

    let r1 = h1.await.unwrap().unwrap();
    let r2 = h2.await.unwrap().unwrap();

    assert_eq!(r1.status, OrderStatus::Filled);
    assert_eq!(r2.status, OrderStatus::Filled);

    assert_eq!(exchange.get_balance(alice, &DefaultAsset::BTC).unwrap().available, dec!(1.0));
    assert_eq!(exchange.get_balance(alice, &DefaultAsset::ETH).unwrap().available, dec!(5.0));
}

// ===== Event stream verification =====

#[tokio::test]
async fn test_event_stream_trade_events() {
    let exchange = default_exchange();
    let mut rx = exchange.subscribe();

    let buyer = exchange.create_account().await.unwrap();
    let seller = exchange.create_account().await.unwrap();
    exchange.deposit(buyer, DefaultAsset::USDT, dec!(100000)).unwrap();
    exchange.deposit(seller, DefaultAsset::BTC, dec!(2.0)).unwrap();

    exchange.submit_order(limit_sell(seller, btc_usdt(), dec!(50000), dec!(1.0))).await.unwrap();
    exchange.submit_order(limit_buy(buyer, btc_usdt(), dec!(50000), dec!(1.0))).await.unwrap();

    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }

    assert!(events.len() >= 3);

    let has_trade = events.iter().any(|e| matches!(e, ExchangeEvent::TradeExecuted(_)));
    assert!(has_trade);

    let order_placed_count = events
        .iter()
        .filter(|e| matches!(e, ExchangeEvent::OrderPlaced { .. }))
        .count();
    assert!(order_placed_count >= 2);
}

#[tokio::test]
async fn test_event_stream_cancel_event() {
    let exchange = default_exchange();
    let mut rx = exchange.subscribe();

    let acc = exchange.create_account().await.unwrap();
    exchange.deposit(acc, DefaultAsset::USDT, dec!(100000)).unwrap();

    let result = exchange.submit_order(limit_buy(acc, btc_usdt(), dec!(50000), dec!(1.0))).await.unwrap();
    exchange.cancel_order(&btc_usdt(), result.order_id).unwrap();

    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }

    let has_cancel = events
        .iter()
        .any(|e| matches!(e, ExchangeEvent::OrderCancelled { .. }));
    assert!(has_cancel);
}

// ===== Error cases =====

#[tokio::test]
async fn test_insufficient_balance_for_order() {
    let exchange = default_exchange();
    let acc = exchange.create_account().await.unwrap();
    exchange.deposit(acc, DefaultAsset::USDT, dec!(100)).unwrap();

    let err = exchange
        .submit_order(limit_buy(acc, btc_usdt(), dec!(50000), dec!(1.0)))
        .await
        .unwrap_err();
    assert!(matches!(err, ExchangeError::InsufficientBalance { .. }));
}

#[tokio::test]
async fn test_cancel_nonexistent_order() {
    let exchange = default_exchange();
    let err = exchange.cancel_order(&btc_usdt(), 999).unwrap_err();
    assert!(matches!(err, ExchangeError::OrderNotFound(999)));
}

#[tokio::test]
async fn test_withdraw_more_than_available() {
    let exchange = default_exchange();
    let acc = exchange.create_account().await.unwrap();
    exchange.deposit(acc, DefaultAsset::BTC, dec!(1.0)).unwrap();

    let err = exchange
        .withdraw(acc, DefaultAsset::BTC, dec!(2.0))
        .unwrap_err();
    assert!(matches!(err, ExchangeError::InsufficientBalance { .. }));
}

#[tokio::test]
async fn test_withdraw_reserved_funds_rejected() {
    let exchange = default_exchange();
    let acc = exchange.create_account().await.unwrap();
    exchange.deposit(acc, DefaultAsset::USDT, dec!(50000)).unwrap();

    exchange.submit_order(limit_buy(acc, btc_usdt(), dec!(50000), dec!(1.0))).await.unwrap();

    let err = exchange
        .withdraw(acc, DefaultAsset::USDT, dec!(1))
        .unwrap_err();
    assert!(matches!(err, ExchangeError::InsufficientBalance { .. }));
}

#[tokio::test]
async fn test_market_order_no_liquidity() {
    let exchange = default_exchange();
    let acc = exchange.create_account().await.unwrap();
    exchange.deposit(acc, DefaultAsset::USDT, dec!(100000)).unwrap();

    let result = exchange
        .submit_order(NewOrder {
            account_id: acc,
            pair: btc_usdt(),
            side: Side::Buy,
            order_type: OrderType::Market,
            price: None,
            quantity: dec!(1.0),
            max_notional: Some(dec!(60000)),
        })
        .await
        .unwrap();

    assert_eq!(result.status, OrderStatus::Rejected);
    assert!(result.trades.is_empty());

    let bal = exchange.get_balance(acc, &DefaultAsset::USDT).unwrap();
    assert_eq!(bal.available, dec!(100000));
    assert_eq!(bal.reserved, Decimal::ZERO);
}

// ===== Order book snapshots =====

#[tokio::test]
async fn test_order_book_snapshot_multi_level() {
    let exchange = default_exchange();

    let seller = exchange.create_account().await.unwrap();
    let buyer = exchange.create_account().await.unwrap();
    exchange.deposit(seller, DefaultAsset::BTC, dec!(10.0)).unwrap();
    exchange.deposit(buyer, DefaultAsset::USDT, dec!(500000)).unwrap();

    exchange.submit_order(limit_sell(seller, btc_usdt(), dec!(51000), dec!(1.0))).await.unwrap();
    exchange.submit_order(limit_sell(seller, btc_usdt(), dec!(52000), dec!(2.0))).await.unwrap();
    exchange.submit_order(limit_sell(seller, btc_usdt(), dec!(53000), dec!(0.5))).await.unwrap();

    exchange.submit_order(limit_buy(buyer, btc_usdt(), dec!(49000), dec!(1.0))).await.unwrap();
    exchange.submit_order(limit_buy(buyer, btc_usdt(), dec!(48000), dec!(3.0))).await.unwrap();

    let snapshot = exchange.order_book(&btc_usdt()).unwrap();

    assert_eq!(snapshot.asks.len(), 3);
    assert_eq!(snapshot.asks[0].0, dec!(51000));
    assert_eq!(snapshot.asks[1].0, dec!(52000));
    assert_eq!(snapshot.asks[2].0, dec!(53000));

    assert_eq!(snapshot.bids.len(), 2);
    assert_eq!(snapshot.bids[0].0, dec!(49000));
    assert_eq!(snapshot.bids[1].0, dec!(48000));

    assert_eq!(snapshot.spread, Some(dec!(2000)));
}

// ===== Trade storage retrieval =====

#[tokio::test]
async fn test_trade_history_retrieval() {
    let exchange = default_exchange();

    let buyer = exchange.create_account().await.unwrap();
    let seller = exchange.create_account().await.unwrap();
    exchange.deposit(buyer, DefaultAsset::USDT, dec!(500000)).unwrap();
    exchange.deposit(seller, DefaultAsset::BTC, dec!(10.0)).unwrap();

    for i in 0..5 {
        let price = dec!(50000) + Decimal::new(i * 100, 0);
        exchange.submit_order(limit_sell(seller, btc_usdt(), price, dec!(0.1))).await.unwrap();
        exchange.submit_order(limit_buy(buyer, btc_usdt(), price, dec!(0.1))).await.unwrap();
    }

    let all_trades = exchange.trades(&btc_usdt(), 100).await;
    assert_eq!(all_trades.len(), 5);

    let limited = exchange.trades(&btc_usdt(), 3).await;
    assert_eq!(limited.len(), 3);
}

// ===== Deposit/withdraw flow =====

#[tokio::test]
async fn test_deposit_withdraw_cycle() {
    let exchange = default_exchange();
    let acc = exchange.create_account().await.unwrap();

    let bal = exchange.deposit(acc, DefaultAsset::BTC, dec!(5.0)).unwrap();
    assert_eq!(bal.available, dec!(5.0));

    let bal = exchange.withdraw(acc, DefaultAsset::BTC, dec!(2.0)).unwrap();
    assert_eq!(bal.available, dec!(3.0));

    let bal = exchange.deposit(acc, DefaultAsset::BTC, dec!(1.0)).unwrap();
    assert_eq!(bal.available, dec!(4.0));

    let bal = exchange.withdraw(acc, DefaultAsset::BTC, dec!(4.0)).unwrap();
    assert_eq!(bal.available, Decimal::ZERO);
}

// ===== Complete trading lifecycle =====

#[tokio::test]
async fn test_full_lifecycle() {
    let exchange = exchange_with_fees();

    let alice = exchange.create_account().await.unwrap();
    let bob = exchange.create_account().await.unwrap();
    let mut rx = exchange.subscribe();

    exchange.deposit(alice, DefaultAsset::USDT, dec!(200000)).unwrap();
    exchange.deposit(bob, DefaultAsset::BTC, dec!(3.0)).unwrap();

    let sell_result = exchange
        .submit_order(limit_sell(bob, btc_usdt(), dec!(50000), dec!(2.0)))
        .await
        .unwrap();
    assert_eq!(sell_result.status, OrderStatus::New);

    let buy_result = exchange
        .submit_order(limit_buy(alice, btc_usdt(), dec!(50000), dec!(1.0)))
        .await
        .unwrap();
    assert_eq!(buy_result.status, OrderStatus::Filled);
    assert_eq!(buy_result.trades.len(), 1);

    let settlement = &buy_result.settlements[0];
    assert!(settlement.buyer_fee > Decimal::ZERO);
    assert!(settlement.seller_fee > Decimal::ZERO);

    let alice_btc = exchange.get_balance(alice, &DefaultAsset::BTC).unwrap();
    assert_eq!(alice_btc.available, dec!(0.998));

    let bob_usdt = exchange.get_balance(bob, &DefaultAsset::USDT).unwrap();
    assert_eq!(bob_usdt.available, dec!(49950));

    let snapshot = exchange.order_book(&btc_usdt()).unwrap();
    assert_eq!(snapshot.asks.len(), 1);
    assert_eq!(snapshot.asks[0].1, dec!(1.0));

    exchange.cancel_order(&btc_usdt(), sell_result.order_id).unwrap();
    let bob_btc = exchange.get_balance(bob, &DefaultAsset::BTC).unwrap();
    assert_eq!(bob_btc.available, dec!(2.0));
    assert_eq!(bob_btc.reserved, Decimal::ZERO);

    let snapshot = exchange.order_book(&btc_usdt()).unwrap();
    assert!(snapshot.asks.is_empty());
    assert!(snapshot.bids.is_empty());

    let trades = exchange.trades(&btc_usdt(), 10).await;
    assert_eq!(trades.len(), 1);

    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    let trade_events = events
        .iter()
        .filter(|e| matches!(e, ExchangeEvent::TradeExecuted(_)))
        .count();
    assert_eq!(trade_events, 1);

    let bal = exchange.withdraw(alice, DefaultAsset::BTC, dec!(0.998)).unwrap();
    assert_eq!(bal.available, Decimal::ZERO);

    assert!(exchange.fee_revenue("BTC").unwrap() > Decimal::ZERO);
    assert!(exchange.fee_revenue("USDT").unwrap() > Decimal::ZERO);
}
