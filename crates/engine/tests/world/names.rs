//! A stand-in for the DNS of the internet.

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
};

use hickory_resolver::proto::{
    op::{Message, ResponseCode},
    rr::{Name, RData, Record, RecordType, rdata},
};
use tokio::net::UdpSocket;

/// A DNS server that knows what a test tells it, for the usual server and the ones of a domain.
#[derive(Clone, Default)]
pub struct Names(Arc<Mutex<Known>>);

type Known = HashMap<(String, RecordType), Vec<RData>>;

impl Names {
    pub async fn start() -> (Self, SocketAddr) {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let names = Self::default();
        let known = names.clone();
        tokio::spawn(async move {
            let mut buffer = [0; 4096];
            while let Ok((size, from)) = socket.recv_from(&mut buffer).await {
                if let Some(answer) = known.answer(&buffer[..size]) {
                    socket.send_to(&answer, from).await.ok();
                }
            }
        });
        (names, address)
    }

    pub fn set(&self, name: &str, kind: RecordType, data: Vec<RData>) {
        self.0.lock().unwrap().insert((name.to_owned(), kind), data);
    }

    /// Its A and AAAA records.
    pub fn leads(&self, name: &str, to: &[&str]) {
        let all: Vec<IpAddr> = to.iter().map(|ip| ip.parse().unwrap()).collect();
        let four =
            |ip: &IpAddr| if let IpAddr::V4(ip) = ip { Some(RData::A((*ip).into())) } else { None };
        let six = |ip: &IpAddr| {
            if let IpAddr::V6(ip) = ip { Some(RData::AAAA((*ip).into())) } else { None }
        };
        self.set(name, RecordType::A, all.iter().filter_map(four).collect());
        self.set(name, RecordType::AAAA, all.iter().filter_map(six).collect());
    }

    /// Adds a TXT record next to the others, as a DNS provider does.
    pub fn add_text(&self, name: &str, value: &str) {
        let text = text(value);
        self.0.lock().unwrap().entry((name.to_owned(), RecordType::TXT)).or_default().push(text);
    }

    pub fn only_text(&self, name: &str, value: &str) {
        self.set(name, RecordType::TXT, vec![text(value)]);
    }

    pub fn remove_text(&self, name: &str, value: &str) {
        let text = text(value);
        let mut known = self.0.lock().unwrap();
        if let Some(all) = known.get_mut(&(name.to_owned(), RecordType::TXT)) {
            all.retain(|there| *there != text);
        }
    }

    pub fn texts(&self, name: &str) -> usize {
        self.0.lock().unwrap().get(&(name.to_owned(), RecordType::TXT)).map_or(0, Vec::len)
    }

    fn answer(&self, question: &[u8]) -> Option<Vec<u8>> {
        let question = Message::from_vec(question).ok()?;
        let query = question.queries.first()?.clone();
        let name = query.name().to_ascii().trim_end_matches('.').to_lowercase();
        let known = self.0.lock().unwrap();
        // A name that a test calls broken.
        if name.starts_with("silent") {
            return None;
        }
        let mut answer = question.into_response();
        let mut add = |name: &Name, data: &[RData]| {
            for data in data {
                answer.add_answer(Record::from_rdata(name.clone(), 60, data.clone()));
            }
        };
        match known.get(&(name.clone(), query.query_type())) {
            Some(data) => add(query.name(), data),
            None => {
                if let Some(alias) = known.get(&(name.clone(), RecordType::CNAME)) {
                    add(query.name(), alias);
                } else if known.keys().any(|(there, _)| *there == name) {
                    // It has other records.
                } else if let Some(data) = star(&known, &name, query.query_type()) {
                    add(query.name(), data);
                } else {
                    answer.metadata.response_code = ResponseCode::NXDomain;
                }
            }
        }
        answer.to_vec().ok()
    }
}

/// A record such as `*.shop.test` answers for names that have none.
fn star<'a>(
    known: &'a HashMap<(String, RecordType), Vec<RData>>,
    name: &str,
    kind: RecordType,
) -> Option<&'a Vec<RData>> {
    let (_, above) = name.split_once('.')?;
    known.get(&(format!("*.{above}"), kind))
}

fn text(value: &str) -> RData {
    RData::TXT(rdata::TXT::try_from(value.to_owned()).unwrap())
}
