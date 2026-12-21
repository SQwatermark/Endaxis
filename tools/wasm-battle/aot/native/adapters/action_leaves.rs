//! 由 CombatActionSequenceRuntime 直接控制的叶子。选择器、普通操作与监控钩子仍复用同一条分派路径。
use super::*;

pub(super) fn bind(h: &Heap, step: V, handlers: V, domain: Domain) -> BoundOperation {
    BoundOperation {
        step,
        domain,
        handler: operations::prebind(h, handlers, domain),
    }
}

impl Context<'_> {
    pub(super) fn physics_cast(&self, step: V) -> R {
        let h = self.h;
        let domain = defs::step_domain(k::PHYSICS_CAST).expect("physics probe operation");
        let op = bind(h, step, bound_handlers(h, self.graph), domain);
        Scope::new(h, self.host).run(h, op, Phase::Execute, defs::stateless(h))
    }

    pub(super) fn bind_boundary(&mut self, step: V, skills: V) -> Result<Node, V> {
        let h = self.h;
        if !h.truth(self.data) {
            let activation = port::rows::activation(h, h.array(Vec::new()));
            self.data = port::rows::boundary(h, k::ALLOWED_NEXT_SKILLS, activation);
        } else if read::kind(h, self.data)? != k::ALLOWED_NEXT_SKILLS {
            return Err(h.error("expected allowed-next-skill registration"));
        }
        Ok(Node::Boundary { step, skills })
    }

    pub(super) fn bind_continuous(&mut self, op: BoundOperation, interval: f32) -> Result<Node, V> {
        let h = self.h;
        if !h.truth(self.data) {
            self.data = port::rows::continuous(
                h,
                k::CONTINUOUS_TARGET_QUERY,
                V::num(0.0),
                V::num(0.0),
                V::NULL,
            );
        } else if read::kind(h, self.data)? != k::CONTINUOUS_TARGET_QUERY {
            return Err(h.error("expected continuous target query state"));
        }
        Ok(Node::Continuous { op, interval })
    }

    pub(super) fn bind_floor(&self, op: BoundOperation, after: V) -> Result<Node, V> {
        let child = Cell::new(V::U);
        if read::body(self.h, self.data)? != V::NULL {
            self.floor_body(Scope::new(self.h, self.host), after, &child)?;
        }
        Ok(Node::HealthFloor { op, after, child })
    }

    fn floor_body(&self, scope: Scope, after: V, child: &Cell<V>) -> R {
        let h = self.h;
        if child.get() == V::U && h.truth(after) {
            // afterSet 在首次绑定时捕获当前上下文，不转发之后的施法变化。
            let context = copy(h, scope.context)?;
            h.define(context, k::EVENT, V::U);
            h.define(context, k::MODIFIER_CONTEXT, V::U);
            let saved = not_null(read::body(h, self.data)?);
            let body = runtime::create_sequence(h, scope.runtime, &[after, context, saved])?;
            self.remember(|| child.set(body));
            write::body(h, self.data, h.fixed(body, slots::RUNTIME_STATE))?;
        }
        Ok(child.get())
    }

    pub(super) fn floor(
        &self,
        scope: Scope,
        op: BoundOperation,
        after: V,
        child: &Cell<V>,
        phase: Phase,
        reason: V,
    ) -> R {
        let h = self.h;
        scope.run(h, op, phase, self.data)?;
        match phase {
            Phase::Execute => {
                let body = self.floor_body(scope, after, child)?;
                if body != V::U {
                    execute(h, body, true)?;
                }
                Ok(V::T)
            }
            Phase::Reset => {
                let body = self.floor_body(scope, after, child)?;
                if body != V::U {
                    reset(h, body, reason)?;
                }
                Ok(V::U)
            }
            _ => Ok(V::U),
        }
    }
}

impl Scope {
    pub(super) fn run(self, h: &Heap, op: BoundOperation, phase: Phase, data: V) -> R {
        operations::run(
            h,
            self.runtime,
            self.context,
            phase,
            &[op.step, self.context, data],
            op.domain,
            op.handler,
        )
    }

    pub(super) fn mark(self, h: &Heap, step: V, method: V, phase: Phase) -> R {
        if phase != Phase::Execute {
            return Ok(V::U);
        }
        operations::reached(h, self.runtime, step)?;
        let mark = h.get(self.context, method)?;
        if mark == V::U {
            return Err(h.error(&format!("{} requires a skill host", h.string(method))));
        }
        h.call(mark, V::U, &[])?;
        Ok(V::T)
    }

    pub(super) fn boundary(self, h: &Heap, step: V, skills: V, data: V, phase: Phase) -> R {
        if phase == Phase::Execute {
            operations::reached(h, self.runtime, step)?;
        } else if phase != Phase::End {
            return Ok(V::U);
        }
        let activation = read::activation(h, data)?;
        let mut ids = h.local_iter(read::registration_ids(h, activation)?)?;
        while let Some(id) = h.local_next(&mut ids)? {
            let finish = call::finish_allowed_next_skills(h, self.context)?;
            if !finish.is_nullish() {
                finish.invoke(h, self.context, &[id])?;
            }
        }
        write::registration_ids(h, activation, h.array(Vec::new()))?;
        if phase == Phase::End {
            return Ok(V::U);
        }
        let register = read::register_allowed_next_skills(h, self.context)?;
        if register != V::U {
            let list = read::registration_ids(h, activation)?;
            let id = h.call(register, V::U, &[skills])?;
            h.array_set(list, h.collection_len(list), id)?;
        }
        let reached = call::reach_skill_operable_boundary(h, self.context)?;
        if !reached.is_nullish() {
            reached.invoke(h, self.context, &[skills])?;
        }
        Ok(V::T)
    }

    pub(super) fn continuous(
        self,
        h: &Heap,
        op: BoundOperation,
        data: V,
        interval: f32,
        phase: Phase,
        delta: V,
    ) -> R {
        if phase == Phase::Tick {
            let timer = (h.num(read::timer(h, data)?) + f64::from(h.num(delta) as f32)) as f32;
            write::timer(h, data, V::num(f64::from(timer)))?;
            let elapsed = (f64::from(timer) - h.num(read::last_find_time(h, data)?)) as f32;
            if elapsed <= interval {
                return Ok(V::U);
            }
            let context = copy(h, self.context)?;
            let group = port::single_target_list(h, &[not_null(read::input_target(h, data)?)])?;
            h.define(context, k::ACTION_INPUT_TARGETS, group);
            operations::dispatch(
                h,
                self.runtime,
                context,
                Phase::Execute,
                &[op.step, context],
                op.domain,
                op.handler,
            )?;
            // 回调可重入并复位同一动作，必须回读当前计时。
            write::last_find_time(h, data, read::timer(h, data)?)?;
            return Ok(V::U);
        }
        if phase == Phase::Execute {
            operations::run(
                h,
                self.runtime,
                self.context,
                phase,
                &[op.step, self.context],
                op.domain,
                op.handler,
            )?;
        }
        write::timer(h, data, V::num(0.0))?;
        write::last_find_time(h, data, V::num(0.0))?;
        let input = if phase == Phase::Execute && h.truth(setup::input_target(h, self.host)?) {
            copy(h, setup::input_target(h, self.host)?)?
        } else {
            V::NULL
        };
        write::input_target(h, data, input)?;
        Ok(V::T)
    }
}
