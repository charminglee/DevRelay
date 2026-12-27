use anyhow::{Result, ensure};
use relay_core::Request;
use serde_json::{Value, json};

pub struct Page {
    first: usize,
    limit: usize,
    seen:  usize,
    items: Vec<Value>,
}

impl Page {
    pub fn new(request: &Request) -> Result<Self> {

        let first = request.args["cursor"].as_str().unwrap_or("0").parse()?;

        let limit = request.args["limit"].as_u64().unwrap_or(100) as usize;

        ensure!((1..=500).contains(&limit), "limit 必须为 1 至 500");

        Ok(Self {
            first,
            limit,
            seen: 0,
            items: vec![],
        })
    }

    pub fn push(&mut self, item: Value) -> bool {

        self.seen += 1;

        if self.seen <= self.first {

            return true;
        }

        if self.items.len() >= self.limit {

            return false;
        }

        self.items.push(item);

        true
    }

    pub fn finish(self) -> Value {

        let next = self.first.saturating_add(self.items.len());

        json!({"items":self.items,"next_cursor":(self.seen>next).then(||next.to_string())})
    }
}

pub fn paginate(request: &Request, values: impl IntoIterator<Item=Value>) -> Result<Value> {

    let mut page = Page::new(request)?;

    for v in values {

        if !page.push(v) {

            break;
        }
    }

    Ok(page.finish())
}
