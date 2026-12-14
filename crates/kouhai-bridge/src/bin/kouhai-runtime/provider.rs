//! Deterministic local test driver. A future gateway must supply its own permission
//! checks and event source. No timers create unsolicited messages here.
use super::*;
#[derive(Clone, Copy)]
pub enum Step {
    Delta(&'static str),
    Finish,
    Fail(&'static str),
}
pub trait ResponseProvider {
    fn poll(&self, part: usize, context: &context::Compiled) -> Step;
}
pub struct TestProvider(pub String);
impl ResponseProvider for TestProvider {
    fn poll(&self, part: usize, context: &context::Compiled) -> Step {
        if context.provider != "TEST"
            || context.domain != "DRY_RUN"
            || context.intent != context::Intent::Reactive
        {
            return Step::Fail("PERMISSION_DENIED");
        }
        match (self.0.as_str(), part) {
            ("fail", 1) => Step::Fail("MODEL_FAILED"),
            ("cancel", 1) => Step::Fail("TEST_CANCELLED"),
            ("alternate", 0) => Step::Delta("[TEST] 第二组固定回复。"),
            ("alternate", _) => Step::Finish,
            (_, 0) => Step::Delta("[TEST] "),
            (_, 1) => Step::Delta("消息已收到。"),
            (_, 2) => Step::Delta("这是本地测试回复，"),
            (_, 3) => Step::Delta("没有调用模型。"),
            _ => Step::Finish,
        }
    }
}
pub struct Job {
    pub op: String,
    pub reply: String,
    part: usize,
    pending: Option<Step>,
    text: String,
    compiling: Option<context::Pending>,
    compiled: Option<context::Compiled>,
}
impl Job {
    pub fn new(op: String, reply: String) -> Self {
        Self {
            op,
            reply,
            part: 0,
            pending: None,
            text: String::new(),
            compiling: None,
            compiled: None,
        }
    }
    pub fn advance(
        &mut self,
        db: &Db,
        provider: &dyn ResponseProvider,
        at: i64,
        history: bool,
    ) -> Result<(Vec<u8>, bool)> {
        if self.pending.is_none() && self.part == 0 {
            if self.compiled.is_none() {
                if self.compiling.is_none() {
                    self.compiling = Some(context::reactive(db, &self.op, at, history)?)
                }
                match self.compiling.as_ref().unwrap().poll() {
                    Ok(None) => return Ok((vec![], false)),
                    Ok(Some(mut c)) => {
                        gateway::inspect(&mut c, at);
                        self.compiled = Some(c)
                    }
                    Err(code) => self.pending = Some(Step::Fail(code)),
                }
            }
            if let Some(c) = &self.compiled {
                use store::Sql;
                let tx = db.unchecked_transaction().sql()?;
                store::generating(&tx, &self.op)?;
                c.record(&tx)?;
                tx.commit().sql()?;
            }
        }
        // A busy commit retries the cached terminal transition, never generation.
        let step = *self
            .pending
            .get_or_insert_with(|| provider.poll(self.part, self.compiled.as_ref().unwrap()));
        match step {
            Step::Delta(text) => {
                let body = json!({"operation_id":self.op,"message_id":self.reply,"part":self.part,"text":text});
                self.text.push_str(text);
                self.part += 1;
                self.pending = None;
                Ok((frame("event", "stream.delta", &uuid(), body), false))
            }
            Step::Finish => Ok((
                store::complete(db, &self.op, &self.reply, &self.text)?,
                true,
            )),
            Step::Fail(code) => Ok((store::fail(db, &self.op, &self.reply, code)?, true)),
        }
    }
}
