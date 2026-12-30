//! Proxies and servers for the tests, all on this computer.

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, copy_bidirectional};
use tokio::net::{TcpListener, TcpStream};

use super::Proxy;

/// Where connections were asked for.
pub(crate) type Seen = Arc<Mutex<Vec<String>>>;

/// A proxy that wants this login and passes everything to servers of the tests:
/// only the port counts. It refuses port 1.
pub(crate) async fn proxy(kind: &'static str, login: Option<(&str, &str)>) -> (Proxy, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let own = login.map_or(String::new(), |(user, password)| format!("{user}:{password}@"));
    let address = format!("{kind}://{own}{}", listener.local_addr().unwrap());
    let login = login.map(|(user, password)| (user.to_string(), password.to_string()));
    let seen = Seen::default();
    let told = seen.clone();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let (login, told) = (login.clone(), told.clone());
            tokio::spawn(async move {
                let _ = if kind == "socks5" {
                    socks5(client, login, told).await
                } else {
                    http(client, told).await
                };
            });
        }
    });
    (address.parse().unwrap(), seen)
}

async fn socks5(
    mut client: TcpStream,
    login: Option<(String, String)>,
    told: Seen,
) -> std::io::Result<()> {
    let mut hello = [0; 3];
    client.read_exact(&mut hello).await?;
    if hello != [5, 1, if login.is_some() { 2 } else { 0 }] {
        return client.write_all(&[5, 0xff]).await;
    }
    client.write_all(&[5, hello[2]]).await?;
    if let Some((user, password)) = login {
        let wanted =
            [&[1, user.len() as u8], user.as_bytes(), &[password.len() as u8], password.as_bytes()];
        let wanted = wanted.concat();
        let mut given = vec![0; wanted.len()];
        client.read_exact(&mut given).await?;
        client.write_all(&[1, u8::from(given != wanted)]).await?;
    }
    let mut head = [0; 4];
    client.read_exact(&mut head).await?;
    let host = if head[3] == 1 {
        let address = client.read_u32().await?;
        std::net::Ipv4Addr::from(address).to_string()
    } else {
        let mut name = vec![0; usize::from(client.read_u8().await?)];
        client.read_exact(&mut name).await?;
        String::from_utf8(name).unwrap()
    };
    let port = client.read_u16().await?;
    told.lock().unwrap().push(format!("{host}:{port}"));
    if port == 80 {
        // Only whether it can be reached is of interest.
        client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return client.read_u8().await.map(|_| ());
    }
    let Ok(mut server) = TcpStream::connect(("127.0.0.1", port)).await else {
        return client.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await;
    };
    client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    copy_bidirectional(&mut client, &mut server).await.map(|_| ())
}

async fn http(client: TcpStream, told: Seen) -> std::io::Result<()> {
    let mut client = BufReader::new(client);
    let mut first = String::new();
    client.read_line(&mut first).await?;
    let mut line = String::new();
    while line != "\r\n" {
        line.clear();
        if client.read_line(&mut line).await? == 0 {
            return Ok(());
        }
    }
    let place = first.split(' ').nth(1).unwrap().to_string();
    told.lock().unwrap().push(place.clone());
    let port: u16 = place.rsplit(':').next().unwrap().parse().unwrap();
    let mut server = TcpStream::connect(("127.0.0.1", port)).await?;
    client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await?;
    copy_bidirectional(&mut client, &mut server).await.map(|_| ())
}

pub(crate) struct Site;

impl Site {
    /// A page that always says the same.
    pub async fn answering(body: &str) -> String {
        let body = body.as_bytes().to_vec();
        Self::open("/", move |_| body.clone()).await
    }

    /// Every name has the address 192.0.2.1 there.
    pub async fn dns() -> String {
        Self::open("/dns-query", |question| {
            let mut answer = question.to_vec();
            answer[2..4].copy_from_slice(&[0x81, 0x80]);
            answer[7] = 1;
            answer.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 192, 0, 2, 1]);
            answer
        })
        .await
    }

    async fn open(
        path: &str,
        answer: impl Fn(&[u8]) -> Vec<u8> + Send + Clone + 'static,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}{path}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let answer = answer.clone();
                tokio::spawn(async move {
                    let mut client = BufReader::new(client);
                    loop {
                        let mut length = 0;
                        loop {
                            let mut line = String::new();
                            if client.read_line(&mut line).await.unwrap_or(0) == 0 {
                                return;
                            }
                            let line = line.to_ascii_lowercase();
                            if let Some(value) = line.strip_prefix("content-length:") {
                                length = value.trim().parse().unwrap();
                            }
                            if line == "\r\n" {
                                break;
                            }
                        }
                        let mut body = vec![0; length];
                        client.read_exact(&mut body).await.unwrap();
                        let body = answer(&body);
                        let head =
                            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                        client.write_all(&[head.as_bytes(), &body].concat()).await.unwrap();
                    }
                });
            }
        });
        url
    }
}
