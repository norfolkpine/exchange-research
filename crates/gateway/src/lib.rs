use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;

use exchange_core::{Exchange, ExchangeConfig, ExchangeEvent, NewOrder};
use exchange_storage::{InMemoryStorage, Storage};
use exchange_types::{DefaultAsset, ExchangeError, OrderStatus, OrderType, Side, TradingPair};
use rust_decimal::Decimal;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;
use tonic::{Request, Response, Status};

pub mod proto {
    tonic::include_proto!("exchange");
}

use proto::exchange_service_server::ExchangeService;
use proto::*;

pub use proto::exchange_service_server::ExchangeServiceServer;

pub struct ExchangeGateway<S: Storage<DefaultAsset> + 'static> {
    exchange: Arc<Exchange<DefaultAsset, S>>,
}

impl ExchangeGateway<InMemoryStorage<DefaultAsset>> {
    pub fn new() -> Self {
        Self {
            exchange: Arc::new(Exchange::new(
                ExchangeConfig::default(),
                InMemoryStorage::new(),
            )),
        }
    }
}

impl<S: Storage<DefaultAsset> + 'static> ExchangeGateway<S> {
    /// Create a gateway wrapping an existing Exchange instance.
    pub fn with_exchange(exchange: Arc<Exchange<DefaultAsset, S>>) -> Self {
        Self { exchange }
    }
}

impl Default for ExchangeGateway<InMemoryStorage<DefaultAsset>> {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(clippy::result_large_err)]
fn parse_asset(s: &str) -> Result<DefaultAsset, Status> {
    match s.to_uppercase().as_str() {
        "BTC" => Ok(DefaultAsset::BTC),
        "ETH" => Ok(DefaultAsset::ETH),
        "USDT" => Ok(DefaultAsset::USDT),
        _ => Err(Status::invalid_argument(format!("unknown asset: {s}"))),
    }
}

#[allow(clippy::result_large_err)]
fn parse_pair(s: &str) -> Result<TradingPair<DefaultAsset>, Status> {
    let parts: Vec<&str> = s.split('/').collect();
    if parts.len() != 2 {
        return Err(Status::invalid_argument(format!(
            "invalid pair format: {s}, expected BASE/QUOTE"
        )));
    }
    let base = parse_asset(parts[0])?;
    let quote = parse_asset(parts[1])?;
    Ok(TradingPair::new(base, quote))
}

#[allow(clippy::result_large_err)]
fn parse_decimal(s: &str, field: &str) -> Result<Decimal, Status> {
    Decimal::from_str(s).map_err(|e| Status::invalid_argument(format!("invalid {field}: {e}")))
}

fn exchange_err_to_status(e: ExchangeError<DefaultAsset>) -> Status {
    match &e {
        ExchangeError::InsufficientBalance { .. } => Status::failed_precondition(e.to_string()),
        ExchangeError::OrderNotFound(_) => Status::not_found(e.to_string()),
        ExchangeError::InvalidOrder(_) => Status::invalid_argument(e.to_string()),
        ExchangeError::InvalidPair(_) => Status::invalid_argument(e.to_string()),
        ExchangeError::SelfTrade { .. } => Status::failed_precondition(e.to_string()),
        ExchangeError::DuplicateSettlement(_) => Status::already_exists(e.to_string()),
        ExchangeError::AccountNotFound(_) => Status::not_found(e.to_string()),
        ExchangeError::InternalError(_) => Status::internal(e.to_string()),
    }
}

fn trade_to_info(t: &exchange_types::Trade<DefaultAsset>) -> TradeInfo {
    TradeInfo {
        trade_id: t.id,
        price: t.price.to_string(),
        quantity: t.quantity.to_string(),
        buy_order_id: t.buy_order_id,
        sell_order_id: t.sell_order_id,
    }
}

fn status_to_string(s: OrderStatus) -> String {
    match s {
        OrderStatus::New => "new".into(),
        OrderStatus::PartiallyFilled => "partially_filled".into(),
        OrderStatus::Filled => "filled".into(),
        OrderStatus::Cancelled => "cancelled".into(),
        OrderStatus::Rejected => "rejected".into(),
    }
}

fn snapshot_to_proto(snap: &exchange_core::OrderBookSnapshot) -> OrderBookSnapshot {
    let bids = snap
        .bids
        .iter()
        .map(|(price, qty, count)| PriceLevel {
            price: price.to_string(),
            quantity: qty.to_string(),
            order_count: *count as u32,
        })
        .collect();
    let asks = snap
        .asks
        .iter()
        .map(|(price, qty, count)| PriceLevel {
            price: price.to_string(),
            quantity: qty.to_string(),
            order_count: *count as u32,
        })
        .collect();
    let spread = snap
        .spread
        .map(|s| s.to_string())
        .unwrap_or_default();
    OrderBookSnapshot {
        bids,
        asks,
        spread,
    }
}

#[tonic::async_trait]
impl<S: Storage<DefaultAsset> + 'static> ExchangeService for ExchangeGateway<S> {
    async fn create_account(
        &self,
        _request: Request<CreateAccountRequest>,
    ) -> Result<Response<CreateAccountResponse>, Status> {
        let id = self.exchange.create_account().await
            .map_err(exchange_err_to_status)?;
        Ok(Response::new(CreateAccountResponse { account_id: id }))
    }

    async fn deposit(
        &self,
        request: Request<DepositRequest>,
    ) -> Result<Response<DepositResponse>, Status> {
        let req = request.into_inner();
        let asset = parse_asset(&req.asset)?;
        let amount = parse_decimal(&req.amount, "amount")?;

        let balance = self.exchange.deposit(req.account_id, asset, amount)
            .map_err(exchange_err_to_status)?;

        Ok(Response::new(DepositResponse {
            available: balance.available.to_string(),
        }))
    }

    async fn withdraw(
        &self,
        request: Request<WithdrawRequest>,
    ) -> Result<Response<WithdrawResponse>, Status> {
        let req = request.into_inner();
        let asset = parse_asset(&req.asset)?;
        let amount = parse_decimal(&req.amount, "amount")?;

        let balance = self.exchange.withdraw(req.account_id, asset, amount)
            .map_err(exchange_err_to_status)?;

        Ok(Response::new(WithdrawResponse {
            available: balance.available.to_string(),
        }))
    }

    async fn get_balances(
        &self,
        request: Request<GetBalancesRequest>,
    ) -> Result<Response<GetBalancesResponse>, Status> {
        let req = request.into_inner();

        let balances = self.exchange.get_all_balances(req.account_id)
            .map_err(exchange_err_to_status)?;

        let infos: Vec<BalanceInfo> = balances
            .iter()
            .map(|(asset, bal)| BalanceInfo {
                asset: asset.to_string(),
                available: bal.available.to_string(),
                reserved: bal.reserved.to_string(),
            })
            .collect();
        Ok(Response::new(GetBalancesResponse { balances: infos }))
    }

    async fn submit_order(
        &self,
        request: Request<SubmitOrderRequest>,
    ) -> Result<Response<SubmitOrderResponse>, Status> {
        let req = request.into_inner();
        let pair = parse_pair(&req.pair)?;
        let side = match req.side.to_lowercase().as_str() {
            "buy" => Side::Buy,
            "sell" => Side::Sell,
            _ => return Err(Status::invalid_argument("side must be 'buy' or 'sell'")),
        };
        let quantity = parse_decimal(&req.quantity, "quantity")?;

        let order_type = match req.order_type.to_lowercase().as_str() {
            "limit" => OrderType::Limit,
            "market" => OrderType::Market,
            _ => {
                return Err(Status::invalid_argument(
                    "order_type must be 'limit' or 'market'",
                ))
            }
        };

        let price = if order_type == OrderType::Limit {
            Some(parse_decimal(&req.price, "price")?)
        } else {
            None
        };

        let max_notional = if req.max_notional.is_empty() {
            None
        } else {
            Some(parse_decimal(&req.max_notional, "max_notional")?)
        };

        let new_order = NewOrder {
            account_id: req.account_id,
            pair,
            side,
            order_type,
            price,
            quantity,
            max_notional,
        };

        let result = self.exchange.submit_order(new_order).await
            .map_err(exchange_err_to_status)?;

        let trade_infos: Vec<TradeInfo> = result.trades.iter().map(trade_to_info).collect();

        Ok(Response::new(SubmitOrderResponse {
            order_id: result.order_id,
            status: status_to_string(result.status),
            trades: trade_infos,
        }))
    }

    async fn cancel_order(
        &self,
        request: Request<CancelOrderRequest>,
    ) -> Result<Response<CancelOrderResponse>, Status> {
        let req = request.into_inner();
        let pair = parse_pair(&req.pair)?;

        self.exchange.cancel_order(&pair, req.order_id)
            .map_err(exchange_err_to_status)?;

        Ok(Response::new(CancelOrderResponse {
            status: status_to_string(OrderStatus::Cancelled),
        }))
    }

    async fn get_order_book(
        &self,
        request: Request<GetOrderBookRequest>,
    ) -> Result<Response<GetOrderBookResponse>, Status> {
        let req = request.into_inner();
        let pair = parse_pair(&req.pair)?;

        let snapshot = self.exchange.order_book(&pair)
            .map_err(exchange_err_to_status)?;

        let proto_snap = snapshot_to_proto(&snapshot);

        Ok(Response::new(GetOrderBookResponse {
            bids: proto_snap.bids,
            asks: proto_snap.asks,
            spread: proto_snap.spread,
        }))
    }

    async fn get_orders(
        &self,
        request: Request<GetOrdersRequest>,
    ) -> Result<Response<GetOrdersResponse>, Status> {
        let req = request.into_inner();
        let pair = if req.pair.is_empty() {
            None
        } else {
            Some(parse_pair(&req.pair)?)
        };
        let status_filter = match req.status.to_lowercase().as_str() {
            "" | "all" => None,
            "open" => Some(OrderStatus::New),
            "filled" => Some(OrderStatus::Filled),
            "cancelled" => Some(OrderStatus::Cancelled),
            other => return Err(Status::invalid_argument(format!("unknown status filter: {other}"))),
        };
        let limit = if req.limit == 0 { 100 } else { req.limit as usize };

        let orders = self.exchange
            .orders_by_account(req.account_id, pair.as_ref(), status_filter, limit)
            .await
            .map_err(exchange_err_to_status)?;

        let order_infos: Vec<OrderInfo> = orders
            .iter()
            .map(|o| OrderInfo {
                order_id: o.id,
                pair: format!("{}", o.pair),
                side: format!("{:?}", o.side),
                order_type: format!("{:?}", o.order_type),
                price: o.price.map(|p| p.to_string()).unwrap_or_default(),
                quantity: o.quantity.to_string(),
                filled_quantity: o.filled_quantity.to_string(),
                status: status_to_string(o.status),
                timestamp: o.timestamp,
            })
            .collect();

        Ok(Response::new(GetOrdersResponse { orders: order_infos }))
    }

    async fn get_trades(
        &self,
        request: Request<GetTradesRequest>,
    ) -> Result<Response<GetTradesResponse>, Status> {
        let req = request.into_inner();
        let pair = parse_pair(&req.pair)?;
        let limit = if req.limit == 0 { 100 } else { req.limit as usize };

        let trades = self.exchange.trades(&pair, limit).await;

        let trade_infos: Vec<TradeInfo> = trades.iter().map(trade_to_info).collect();
        Ok(Response::new(GetTradesResponse { trades: trade_infos }))
    }

    type StreamTradesStream =
        Pin<Box<dyn tokio_stream::Stream<Item = Result<TradeEvent, Status>> + Send>>;

    async fn stream_trades(
        &self,
        request: Request<StreamTradesRequest>,
    ) -> Result<Response<Self::StreamTradesStream>, Status> {
        let req = request.into_inner();
        let pair = parse_pair(&req.pair)?;

        let rx = self.exchange.subscribe();
        let stream = BroadcastStream::new(rx).filter_map(move |result| match result {
            Ok(ExchangeEvent::TradeExecuted(trade)) if trade.pair == pair => {
                Some(Ok(TradeEvent {
                    trade: Some(trade_to_info(&trade)),
                }))
            }
            _ => None,
        });

        Ok(Response::new(Box::pin(stream)))
    }

    type StreamOrderBookStream =
        Pin<Box<dyn tokio_stream::Stream<Item = Result<OrderBookSnapshot, Status>> + Send>>;

    async fn stream_order_book(
        &self,
        request: Request<StreamOrderBookRequest>,
    ) -> Result<Response<Self::StreamOrderBookStream>, Status> {
        let req = request.into_inner();
        let pair = parse_pair(&req.pair)?;

        let exchange = self.exchange.clone();
        let rx = self.exchange.subscribe();

        // Send a snapshot every time a trade happens on this pair
        let stream = BroadcastStream::new(rx).filter_map(move |result| {
            let exchange = exchange.clone();
            match result {
                Ok(ExchangeEvent::TradeExecuted(trade)) if trade.pair == pair => {
                    let pair = pair;
                    Some(async move {
                        match exchange.order_book(&pair) {
                            Ok(snap) => Ok(snapshot_to_proto(&snap)),
                            Err(e) => Err(exchange_err_to_status(e)),
                        }
                    })
                }
                _ => None,
            }
        })
        .then(|fut| fut);

        Ok(Response::new(Box::pin(stream)))
    }
}
