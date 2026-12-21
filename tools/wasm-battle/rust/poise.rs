use super::*;

impl Engine<'_> {
    fn knots(&self, value: f64) -> usize {
        let lost = 1. - value / self.p.poise;
        self.p.knots.iter().filter(|t| lost >= **t - EPS).count()
    }
    fn break_effect(&mut self, source: usize, def: usize) -> Result<usize> {
        if def == 0 {
            return Err(Fault::Unsupported("poise break definition"));
        }
        let board = Board::defaults(&self.p.effects[def - 1].initial, 0);
        let c = Context {
            origin: self.p.break_origin,
            ..Context::actor(source)
        };
        self.grant(c, ENEMY, def, board, GrantInfo::default())
    }
    pub fn apply_poise(&mut self, c: Context, base: f64, amount: f64) -> Result {
        let before = self.w.poise;
        let mut broke = false;
        if self.p.poise > EPS {
            let value = (before - amount).clamp(0., self.p.poise);
            if (value - before).abs() > EPS {
                self.w.poise = value
            }
            let previous = self.knots(before);
            let current = self.knots(self.w.poise);
            let payload = Payload {
                source: c.source,
                cast: c.cast,
                target: ENEMY,
                ..Payload::default()
            };
            if current > previous {
                emit!(self, Knot, c.source, previous, current);
                self.dispatch(ENEMY, Signal::poiseKnotBreak, payload)?;
            }
            if self.w.poise <= EPS && self.w.recovery <= 0. {
                broke = true;
                self.w.recovery = self.p.recovery;
                let actor = &self.p.actors[c.source - 1];
                self.w.vulnerability = self.break_effect(c.source, actor.vulnerable)?;
                self.w.finisher = self.break_effect(c.source, actor.finisher)?;
                self.dispatch(ENEMY, Signal::poiseZero, payload)?;
            }
        }
        emit!(
            self,
            Poise,
            c.source,
            base,
            before,
            self.w.poise,
            amount,
            broke as u8,
            (self.w.recovery > 0.) as u8
        );
        Ok(())
    }
    pub fn tick_poise(&mut self) -> Result {
        if self.w.recovery <= 0. {
            return Ok(());
        }
        self.w.recovery -= DT * self.global_scale();
        if self.w.recovery <= 0. {
            self.w.poise = self.p.poise;
            let finisher = std::mem::take(&mut self.w.finisher);
            let vulnerability = std::mem::take(&mut self.w.vulnerability);
            self.finish(finisher, Reason::other)?;
            self.finish(vulnerability, Reason::other)?;
            emit!(self, Recovered, self.w.poise)
        }
        Ok(())
    }
}
