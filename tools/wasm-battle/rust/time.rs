use super::*;

fn bezier(a: f64, b: f64, c: f64, d: f64, t: f64) -> f64 {
    let u = 1. - t;
    u * u * u * a + 3. * u * u * t * b + 3. * u * t * t * c + t * t * t * d
}

// 按时间解带权三次曲线。冻结等时钟受全局倍率影响，无法按整数帧查表。
fn sample(keys: &[Knot], t: f64) -> f64 {
    let first = &keys[0];
    let last = keys.last().unwrap();
    if t <= first.time {
        return first.value;
    }
    if t >= last.time {
        return last.value;
    }
    let j = keys.partition_point(|k| k.time < t);
    let (a, b) = (&keys[j - 1], &keys[j]);
    if a.step_out || b.step_in {
        return a.value;
    }
    let x = (b.time - a.time) * a.outgoing;
    let y = (b.time - a.time) * b.incoming;
    let mut low = 0.;
    let mut high = 1.;
    for _ in 0..32 {
        let mid = (low + high) * 0.5;
        if bezier(a.time, a.time + x, b.time - y, b.time, mid) < t {
            low = mid
        } else {
            high = mid
        }
    }
    bezier(
        a.value,
        a.value + x * a.slope_out,
        b.value - y * b.slope_in,
        b.value,
        (low + high) * 0.5,
    )
}
impl Dilation {
    fn tick(&mut self, def: &Curve, dt: f64) {
        if !def.keys.is_empty() {
            let progress = if self.duration > 0. {
                (self.elapsed / self.duration).min(1.)
            } else {
                0.
            };
            self.scale = sample(&def.keys, progress).max(0.)
        }
        self.elapsed += dt;
    }
}
impl Engine<'_> {
    fn dilation(&mut self, event: u8, d: &Dilation) {
        emit!(
            self,
            Clock,
            event,
            d.id,
            d.target,
            d.ctx.source,
            d.ctx.cast,
            d.ctx.producer,
            d.curve,
            d.scale,
            d.duration
        );
    }
    pub fn start_clock(
        &mut self,
        ctx: Context,
        s: &mut Scope,
        curve: usize,
        target: usize,
        ignored: Vec<usize>,
        link: bool,
    ) -> Result {
        let def = &self.p.curves[curve - 1];
        let duration = self.w.read(ctx, &s.board, def.seconds);
        let influence = self.w.read(ctx, &s.board, def.influence);
        self.w.next_clock += 1;
        let mut d = Dilation {
            id: self.w.next_clock,
            curve,
            elapsed: 0.,
            ctx,
            target,
            scale: 1.,
            duration,
            influence,
            ignored,
        };
        let clocks = if def.global {
            &mut self.w.global
        } else {
            &mut self.w.clocks
        };
        if let Some(index) = clocks.iter().rposition(|other| {
            other.target == target && self.p.curves[other.curve - 1].slot == def.slot
        }) {
            if self.p.curves[clocks[index].curve - 1].priority > def.priority {
                self.dilation(2, &d);
                return Ok(());
            }
            let replaced = clocks.remove(index);
            self.dilation(3, &replaced);
        }
        d.scale = self.w.read(ctx, &s.board, def.constant);
        d.tick(def, 0.);
        self.dilation(1, &d);
        if link {
            s.clocks.push((s.interval, d.id))
        }
        if def.global {
            self.w.global.push(d)
        } else {
            self.w.clocks.push(d)
        }
        Ok(())
    }
    pub fn update_clocks(&mut self) {
        let global_dt = DT * self.global_scale();
        for global in [false, true] {
            let len = if global {
                self.w.global.len()
            } else {
                self.w.clocks.len()
            };
            for i in (0..len).rev() {
                let clocks = if global {
                    &mut self.w.global
                } else {
                    &mut self.w.clocks
                };
                let d = &mut clocks[i];
                let def = &self.p.curves[d.curve - 1];
                if d.duration >= 0. && d.elapsed > d.duration + EPS {
                    let expired = clocks.remove(i);
                    self.dilation(0, &expired)
                } else {
                    d.tick(def, if def.scaled { global_dt } else { DT })
                }
            }
        }
    }
    fn active_global(&self) -> Option<&Dilation> {
        let mut scale = f64::MAX;
        let mut current = None;
        for d in &self.w.global {
            if d.scale < scale - EPS {
                scale = d.scale;
                current = Some(d)
            }
        }
        current
    }
    pub fn global_scale(&self) -> f64 {
        self.active_global().map_or(1., |d| d.scale)
    }
    pub fn cooldown_frames(&self) -> f64 {
        self.active_global()
            .filter(|a| a.elapsed <= a.influence)
            .map_or(1., |a| DT * a.scale * 30.)
    }
    pub fn ignore_global(&mut self, id: usize, ignore: bool) {
        let ids = &mut self.w.ignore_global;
        if ignore {
            if !ids.contains(&id) {
                ids.push(id)
            }
        } else {
            ids.retain(|v| *v != id)
        }
    }
    pub fn stop_clock(&mut self, id: usize) {
        for global in [false, true] {
            let clocks = if global {
                &mut self.w.global
            } else {
                &mut self.w.clocks
            };
            if let Some(ix) = clocks.iter().position(|d| d.id == id) {
                let d = clocks.remove(ix);
                self.dilation(4, &d);
                return;
            }
        }
    }
    // 顿帧立即生效。投射物在干员前命中时，本帧尚未推进的干员也读取首个采样。
    pub fn delta(&self, id: usize) -> f64 {
        let local = self
            .w
            .clocks
            .iter()
            .filter(|v| v.target == id)
            .fold(1., |a, v| a * v.scale);
        let global = if self.w.ignore_global.contains(&id)
            || self.w.global.iter().any(|v| v.ignored.contains(&id))
        {
            1.
        } else {
            self.global_scale()
        };
        DT * (global * local)
    }
}
