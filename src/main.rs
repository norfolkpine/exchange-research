#[cfg(feature = "grpc")]
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;

    use exchange_core::{Exchange, ExchangeConfig};
    use exchange_gateway::{ExchangeGateway, ExchangeServiceServer};
    use tonic::transport::Server;

    let addr = "[::1]:50051".parse()?;

    #[cfg(feature = "postgres")]
    let service = {
        use exchange_types::{DefaultAsset, TradingPair};

        let database_url = std::env::var("DATABASE_URL")
            .expect("DATABASE_URL must be set when using postgres feature");

        let known_pairs = vec![
            TradingPair::new(DefaultAsset::BTC, DefaultAsset::USDT),
            TradingPair::new(DefaultAsset::ETH, DefaultAsset::USDT),
            TradingPair::new(DefaultAsset::ETH, DefaultAsset::BTC),
        ];

        let pg_storage = exchange_pg_storage::PostgresStorage::connect(&database_url).await?;
        pg_storage.run_migrations().await?;

        let exchange = Arc::new(Exchange::new(ExchangeConfig::default(), pg_storage));
        exchange.recover_from_storage(&known_pairs).await?;

        println!("Exchange server listening on {addr} (PostgreSQL storage)");

        let gateway = ExchangeGateway::with_exchange(exchange);
        ExchangeServiceServer::new(gateway)
    };

    #[cfg(not(feature = "postgres"))]
    let service = {
        let exchange = Arc::new(Exchange::new(
            ExchangeConfig::default(),
            exchange_storage::InMemoryStorage::new(),
        ));

        println!("Exchange server listening on {addr} (in-memory storage)");

        let gateway = ExchangeGateway::with_exchange(exchange);
        ExchangeServiceServer::new(gateway)
    };

    Server::builder()
        .add_service(service)
        .serve(addr)
        .await?;

    Ok(())
}

#[cfg(not(feature = "grpc"))]
fn main() {
    println!("Exchange library built without gRPC support.");
    println!("Use the exchange-core crate directly for programmatic access.");
}
