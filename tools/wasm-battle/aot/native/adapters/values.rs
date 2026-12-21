//! 绑定到编译图的输入、黑板和条件宿主。所有读取保持与宿主共享同一个作用域。
use super::value_definitions as definitions;
use super::values_ports::{
    action_blackboard as board, action_blackboard_operation_executor as executor,
    action_graph_execution as graph, call, keys as k, read, write,
};
use crate::battle::values::{
    self, Blackboard, Calculation, Condition, Conditions, Evaluation, Operand, Operation,
};
use crate::{
    rule_bridge,
    step_bridge::programs::{PredicatePlan, ValueOperand},
    Heap, R, V,
};

#[path = "value_operations.rs"]
mod operations;
pub(super) use operations::{read_setting, store_damage, store_property, update};

fn number(value: V) -> Option<f64> {
    value.is_num().then(|| value.number())
}

struct Layers<'a>(&'a Heap);

impl Blackboard for Layers<'_> {
    type Id = V;
    type Error = V;

    fn direct(&self, layer: V, key: V) -> Result<Option<V>, V> {
        let map = read::values(self.0, layer)?;
        // 显式写入 undefined 也会遮蔽实体层。
        Ok(self.0.map_entry(map, key))
    }
    fn entity(&self, layer: V) -> Result<Option<V>, V> {
        let entity = read::entity(self.0, layer)?;
        Ok((!entity.is_nullish()).then_some(entity))
    }
    fn number(&self, value: V) -> Option<f64> {
        number(value)
    }
    fn write(&self, layer: V, key: V, value: V) -> Result<(), V> {
        let h = self.0;
        h.table_call(read::values(h, layer)?, "set", &[key, value])?;
        for detail in Detail::ALL {
            detail.clear(h, layer, key)?;
        }
        Ok(())
    }
}

pub(super) fn read_action_blackboard(h: &Heap, state: V, key: V) -> R {
    Ok(values::read(&Layers(h), state, key)?.unwrap_or(V::U))
}

pub(super) fn write_value(h: &Heap, state: V, key: V, value: V) -> R {
    Layers(h).write(state, key, value)?;
    Ok(V::U)
}

pub(super) fn assign_action_blackboard(h: &Heap, state: V, values: V) -> R {
    if values != V::U {
        for (key, value) in h.entries(values)? {
            Layers(h).write(state, key, value)?;
        }
    }
    Ok(V::U)
}

pub(super) fn dynamic_blackboard_target(h: &Heap, state: V, key: V) -> R {
    if !key.is_str() {
        return Err(h.error("Expected a blackboard key"));
    }
    values::dynamic_target(&Layers(h), state, &h.text(key))
}

pub(super) fn assign_dynamic_blackboard(h: &Heap, state: V, key: V, value: V) -> R {
    let target = dynamic_blackboard_target(h, state, key)?;
    values::assign(&Layers(h), target, key, value).map(V::bool)
}

pub(super) fn assign_dynamic_blackboard_unconditionally(h: &Heap, state: V, key: V, value: V) -> R {
    write_value(h, dynamic_blackboard_target(h, state, key)?, key, value)
}

pub(super) fn assign_dynamic(h: &Heap, object: V, key: V, value: V) -> R {
    assign_dynamic_blackboard(h, h.fixed(object, board::STATE), key, value)
}

pub(super) fn assign_dynamic_unconditionally(h: &Heap, object: V, key: V, value: V) -> R {
    assign_dynamic_blackboard_unconditionally(h, h.fixed(object, board::STATE), key, value)
}

fn detail_layer(h: &Heap, layer: V, key: V) -> R {
    if h.map_entry(read::values(h, layer)?, key).is_some() {
        Ok(layer)
    } else {
        read::entity(h, layer)
    }
}

/// 计算明细与数值按相同的遮蔽规则查找。写入新值时两个来源都必须失效。
#[derive(Clone, Copy)]
enum Detail {
    Intensity,
    Calculation,
}

impl Detail {
    const ALL: [Self; 2] = [Self::Intensity, Self::Calculation];

    fn field(self) -> V {
        match self {
            Self::Intensity => k::ARTS_INTENSITY_FACTORS,
            Self::Calculation => k::VALUE_CALCULATIONS,
        }
    }

    fn map(self, h: &Heap, layer: V) -> R {
        match self {
            Self::Intensity => read::arts_intensity_factors(h, layer),
            Self::Calculation => read::value_calculations(h, layer),
        }
    }

    fn get(self, h: &Heap, layer: V, key: V) -> R {
        if layer.is_nullish() {
            return Ok(V::U);
        }
        let map = self.map(h, layer)?;
        Ok(if map.is_nullish() {
            V::U
        } else {
            h.map_value(map, key)
        })
    }

    fn clear(self, h: &Heap, layer: V, key: V) -> Result<(), V> {
        let map = self.map(h, layer)?;
        if !map.is_nullish() {
            h.table_call(map, "delete", &[key])?;
        }
        Ok(())
    }

    fn ensure(self, h: &Heap, layer: V) -> R {
        let map = self.map(h, layer)?;
        if !map.is_nullish() {
            return Ok(map);
        }
        let created = h.collection_new("Map", &[])?;
        h.set(layer, self.field(), created)?;
        Ok(created)
    }
}

pub(super) fn get_value_calculation(h: &Heap, object: V, key: V) -> R {
    let source = detail_layer(h, h.fixed(object, board::STATE), key)?;
    Detail::Calculation.get(h, source, key)
}

pub(super) fn set_value_calculation(h: &Heap, object: V, key: V, calculation: V) -> R {
    let layer = dynamic_blackboard_target(h, h.fixed(object, board::STATE), key)?;
    if calculation == V::U {
        Detail::Calculation.clear(h, layer, key)?;
    } else {
        let map = Detail::Calculation.ensure(h, layer)?;
        h.table_call(
            map,
            "set",
            &[key, limit_value_calculation(h, calculation, V::U)?],
        )?;
    }
    Ok(V::U)
}

pub(super) fn get_arts_intensity_factor(h: &Heap, object: V, key: V) -> R {
    let source = detail_layer(h, h.fixed(object, board::STATE), key)?;
    Detail::Intensity.get(h, source, key)
}

pub(super) fn set_arts_intensity_factor(h: &Heap, object: V, key: V, factor: V) -> R {
    let layer = dynamic_blackboard_target(h, h.fixed(object, board::STATE), key)?;
    if factor != V::U
        && number(read::multiplier(h, factor)?).is_some_and(|n| n.is_finite() && n > 0.0)
    {
        let map = Detail::Intensity.ensure(h, layer)?;
        h.table_call(map, "set", &[key, factor])?;
    } else {
        Detail::Intensity.clear(h, layer, key)?;
    }
    Ok(V::U)
}

pub(super) fn limit_value_calculation(h: &Heap, source: V, depth: V) -> R {
    let depth = if depth == V::U { 4.0 } else { h.num(depth) };
    let copy = h.record(
        definitions::CALCULATION,
        &[
            read::operation(h, source)?,
            read::left(h, source)?,
            read::right(h, source)?,
            read::result(h, source)?,
        ],
    );
    for field in [
        k::SOURCE_KIND,
        k::SOURCE_COLUMN,
        k::SOURCE_SKILL_ID,
        k::SOURCE_SKILL_LEVEL,
        k::SOURCE_KEY,
        k::LEFT_KEY,
        k::RIGHT_KEY,
    ] {
        let value = h.get(source, field)?;
        if value != V::U {
            h.set(copy, field, value)?;
        }
    }
    if depth > 1.0 {
        for field in [k::LEFT_CALCULATION, k::RIGHT_CALCULATION] {
            let value = if field == k::LEFT_CALCULATION {
                read::left_calculation(h, source)?
            } else {
                read::right_calculation(h, source)?
            };
            if h.truth(value) {
                h.set(
                    copy,
                    field,
                    limit_value_calculation(h, value, V::num(depth - 1.0))?,
                )?;
            }
        }
    }
    Ok(copy)
}

pub(super) fn create_action_blackboard_state(h: &Heap, initial: V, entity: V) -> R {
    let values = h.collection_new("Map", &[])?;
    if h.truth(initial) {
        for (key, value) in h.entries(initial)? {
            h.table_call(values, "set", &[key, value])?;
        }
    }
    Ok(h.record(definitions::LAYER, &[values, entity]))
}

pub(super) fn copy_blackboard_layer(h: &Heap, source: V, entity: V, defaults: V) -> R {
    let entity = if entity == V::U {
        read::entity(h, source)?
    } else {
        entity
    };
    let layer = create_action_blackboard_state(h, defaults, entity)?;
    h.copy_map_into(read::values(h, layer)?, read::values(h, source)?)?;
    for detail in Detail::ALL {
        let map = detail.map(h, source)?;
        if h.truth(map) {
            let copy = h.collection_new("Map", &[])?;
            h.copy_map_into(copy, map)?;
            h.set(layer, detail.field(), copy)?;
        }
    }
    Ok(layer)
}

pub(super) fn create_local_blackboard_state(
    h: &Heap,
    parent: V,
    initial: V,
    inherit: V,
    entity_values: V,
    assignments: V,
    resolve: V,
) -> R {
    let entity = if entity_values == V::U && assignments == V::U {
        read::entity(h, parent)?
    } else {
        create_action_blackboard_state(h, entity_values, V::U)?
    };
    if h.truth(assignments) && h.truth(entity) {
        let resolve = (resolve != V::U).then(|| h.bind_callback(resolve, V::U));
        for (key, operand) in h.entries(assignments)? {
            let map = read::values(h, entity)?;
            let value = match resolve {
                Some(callback) => callback.invoke(h, &[operand])?,
                None => resolve_blackboard_operand(h, operand, parent)?,
            };
            h.table_call(map, "set", &[key, value])?;
            let source_key = value_input_blackboard_key(h, operand)?;
            if source_key == V::U {
                continue;
            }
            let source = detail_layer(h, parent, source_key)?;
            for detail in Detail::ALL {
                let value = detail.get(h, source, source_key)?;
                if value != V::U {
                    h.table_call(detail.ensure(h, entity)?, "set", &[key, value])?;
                }
            }
        }
    }
    if h.truth(inherit) {
        copy_blackboard_layer(h, parent, entity, initial)
    } else {
        create_action_blackboard_state(h, initial, entity)
    }
}

// 定义中的链接只展开一次。变量值、缺省处理和读取观察者仍在实际求值时处理。
fn expression(h: &Heap, mut input: V, link: V) -> R {
    while read::kind(h, input)? == link {
        input = read::expression(h, read::node(h, input)?)?;
    }
    Ok(input)
}

pub(super) fn number_input(h: &Heap, input: V) -> Result<ValueOperand, V> {
    if input.is_num() {
        return Ok(ValueOperand {
            expression: input,
            operand: Operand::Constant(input.number()),
        });
    }
    h.action_programs.values.resolve(input, || {
        let expression = expression(h, input, k::VALUE_NODE)?;
        let operand = match read::kind(h, expression)? {
            k::CONSTANT => Operand::Constant(h.num(read::value(h, expression)?)),
            k::PARAMETER => Operand::Parameter(read::parameter(h, expression)?),
            _ => Operand::Variable(read::key(h, expression)?),
        };
        Ok(ValueOperand {
            expression,
            operand,
        })
    })
}

fn predicate(h: &Heap, input: V) -> Result<PredicatePlan, V> {
    h.action_programs.conditions.resolve(input, || {
        let expression = expression(h, input, k::CONDITION_NODE)?;
        let kind = read::kind(h, expression)?;
        let condition = match kind {
            k::CHECK_ACTION_RESULT => Condition::Action,
            k::NOT => Condition::Not(read::condition(h, expression)?),
            k::ALL | k::ANY => {
                let children = read::conditions(h, expression)?;
                Condition::Group {
                    all: kind == k::ALL,
                    children,
                    count: h.collection_len(children),
                }
            }
            _ => Condition::Predicate(expression),
        };
        let invokes = match condition {
            Condition::Action => Some(true),
            Condition::Predicate(_) => Some(false),
            _ => None,
        };
        Ok(PredicatePlan {
            input: condition,
            expression,
            invokes,
        })
    })
}

pub(super) fn value_input_expression(h: &Heap, input: V) -> R {
    if input.is_num() {
        return Ok(input);
    }
    Ok(number_input(h, input)?.expression)
}

pub(super) fn condition_input_expression(h: &Heap, input: V) -> R {
    Ok(predicate(h, input)?.expression)
}

pub(super) fn string_input_expression(h: &Heap, mut input: V) -> R {
    while !input.is_str() && h.contains(k::KIND, input) {
        input = read::expression(h, read::node(h, input)?)?;
    }
    Ok(input)
}

pub(super) fn value_input_blackboard_key(h: &Heap, input: V) -> R {
    if input.is_num() {
        return Ok(V::U);
    }
    Ok(number_input(h, input)?.key())
}

pub(super) fn get_value(h: &Heap, object: V, key: V) -> R {
    let value = read_action_blackboard(h, h.fixed(object, board::STATE), key)?;
    let observer = h.fixed(object, board::OBSERVE_READ);
    if !observer.is_nullish() {
        h.bind_callback(observer, object).invoke(h, &[key, value])?;
    }
    Ok(value)
}

pub(super) fn get_number(h: &Heap, object: V, key: V) -> R {
    let value = get_value(h, object, key)?;
    Ok(if value.is_num() { value } else { V::U })
}

pub(super) fn get_string(h: &Heap, object: V, key: V) -> R {
    let value = get_value(h, object, key)?;
    Ok(if value.is_str() { value } else { V::U })
}

fn board_number(h: &Heap, object: V, key: V) -> R {
    if h.known_instance(object, board::LAYOUT) {
        get_number(h, object, key)
    } else {
        call::get_number(h, object)?.invoke(h, object, &[key])
    }
}

pub(super) fn resolve_action_string_operand(h: &Heap, input: V, object: V, identifier: V) -> R {
    let expr = string_input_expression(h, input)?;
    if expr.is_str() {
        return Ok(expr);
    }
    let key = read::blackboard_key(h, expr)?;
    let value = if object.is_nullish() {
        V::U
    } else if h.known_instance(object, board::LAYOUT) {
        get_string(h, object, key)?
    } else {
        call::get_string(h, object)?.invoke(h, object, &[key])?
    };
    if identifier != V::U && !h.truth(value) {
        return Err(h.error(&format!(
            "{} blackboard '{}' is missing",
            h.string(identifier),
            h.string(key)
        )));
    }
    if value == V::U {
        return Err(h.error(&format!("missing string variable '{}'", h.string(key))));
    }
    Ok(value)
}

fn missing(h: &Heap, key: V) -> V {
    h.error(&format!(
        "action blackboard value '{}' is missing",
        h.string(key)
    ))
}

pub(super) fn read_required_action_number(h: &Heap, object: V, key: V) -> R {
    match board_number(h, object, key)? {
        V::U => Err(missing(h, key)),
        value => Ok(value),
    }
}

fn resolved(h: &Heap, input: ValueOperand, read_key: impl FnOnce(V) -> R) -> R {
    let expr = input.expression;
    input
        .operand
        .resolve(
            |key| read_key(key).map(number),
            |key| match read::fallback(h, expr)? {
                V::U => Err(missing(h, key)),
                value => Ok(h.num(value)),
            },
            |id| {
                h.error(&format!(
                    "macro parameter '{}' outside a macro call host",
                    h.string(id)
                ))
            },
        )
        .map(V::num)
}

pub(super) fn resolve_blackboard_expression(h: &Heap, expr: V, reader: V) -> R {
    resolved(h, number_input(h, expr)?, |key| {
        h.bind_callback(reader, V::U).invoke(h, &[key])
    })
}

pub(super) fn resolve_action_operand(h: &Heap, operand: V, reader: V) -> R {
    resolve_blackboard_expression(h, operand, reader)
}

pub(super) fn resolve_blackboard_operand(h: &Heap, operand: V, state: V) -> R {
    resolved(h, number_input(h, operand)?, |key| {
        read_action_blackboard(h, state, key)
    })
}

pub(super) fn resolve_action_value_operand(h: &Heap, operand: V, object: V) -> R {
    if operand.is_num() {
        return Ok(operand);
    }
    read_operand(h, number_input(h, operand)?, object)
}

pub(super) fn read_operand(h: &Heap, input: ValueOperand, object: V) -> R {
    resolved(h, input, |key| board_number(h, object, key))
}

pub(super) fn resolve_skill_setting_factor(h: &Heap, operand: V, object: V) -> R {
    let key = value_input_blackboard_key(h, operand)?;
    if key == V::U {
        return Ok(V::U);
    }
    if h.known_instance(object, board::LAYOUT) {
        get_arts_intensity_factor(h, object, key)
    } else {
        call::get_arts_intensity_factor(h, object)?.invoke(h, object, &[key])
    }
}

fn operation(op: V) -> Option<Operation> {
    Some(match op {
        k::ASSIGN => Operation::Assign,
        k::ADD => Operation::Add,
        k::MULTIPLY => Operation::Multiply,
        k::DIVIDE => Operation::Divide,
        k::FLOOR => Operation::Floor,
        k::CEIL => Operation::Ceil,
        k::ROUND_TO_INT => Operation::RoundToInt,
        _ => return None,
    })
}

fn calculate(h: &Heap, kind: Calculation, op: V, left: V, right: V) -> R {
    Ok(operation(op)
        .and_then(|op| values::calculate(kind, op, h.num(left), h.num(right)))
        .map_or(V::U, V::num))
}

pub(super) fn evaluate_action_value_operation(h: &Heap, op: V, old: V, operand: V) -> R {
    calculate(h, Calculation::Update, op, old, operand)
}

pub(super) fn evaluate_action_value_calculation(h: &Heap, op: V, left: V, right: V) -> R {
    calculate(h, Calculation::Expression, op, left, right)
}

pub(super) fn round_to_even(h: &Heap, value: V) -> R {
    Ok(V::num(values::round_to_even(h.num(value))))
}

pub(super) fn to_unity_int32(h: &Heap, value: V) -> R {
    Ok(V::num(values::unity_int(h.num(value))))
}

// 普通条件由分派表求值。只有引用动作结果的条件才在图上分配消费路径。
struct Tree<'a> {
    h: &'a Heap,
    context: Context,
}

#[derive(Clone, Copy)]
enum Context {
    Inspect,
    Dispatch { handlers: V, context: V },
    Graph { object: V, host: V, consumer: V },
}

impl<'a> Tree<'a> {
    fn graph(h: &'a Heap, object: V, consumer: V) -> Self {
        Self {
            h,
            context: Context::Graph {
                object,
                host: h.fixed(object, graph::HOST),
                consumer,
            },
        }
    }

    fn invokes(&self, input: V) -> Result<bool, V> {
        let scan = Tree {
            h: self.h,
            context: Context::Inspect,
        };
        values::invokes_action(&scan, input)
    }

    fn execution(&self, input: V, path: V) -> R {
        let Context::Graph {
            object, consumer, ..
        } = self.context
        else {
            return Err(self
                .h
                .error("checkActionResult must be evaluated by its action graph invocation"));
        };
        graph::evaluation(self.h, object, &[input, consumer, path])
    }
}

impl Conditions for Tree<'_> {
    type Id = V;
    type Error = V;

    fn condition(&self, input: V) -> Result<Condition<V>, V> {
        let h = self.h;
        if matches!(self.context, Context::Graph { .. }) && !self.invokes(input)? {
            return Ok(Condition::Predicate(input));
        }
        Ok(predicate(h, input)?.input)
    }

    fn child(&self, children: V, index: usize) -> Option<V> {
        let child = self.h.array_get(children, index);
        (child != V::U || self.h.array_has(children, index)).then_some(child)
    }
}

impl values::Dependencies for Tree<'_> {
    fn cached(&self, input: V) -> Option<bool> {
        self.h.action_programs.conditions.get(input)?.invokes
    }
    fn save(&self, input: V, result: bool) -> Result<(), V> {
        self.h
            .action_programs
            .conditions
            .update(input, |plan| plan.invokes = Some(result));
        Ok(())
    }
}

impl Evaluation for Tree<'_> {
    type Path = V;
    fn nested(&self, path: V, index: Option<usize>) -> V {
        if !matches!(self.context, Context::Graph { .. }) {
            return V::U;
        }
        let base = self.h.text(path);
        self.h.str(&match index {
            Some(index) => format!("{base}/{index}"),
            None => format!("{base}/not"),
        })
    }

    fn predicate(&self, input: V) -> Result<bool, V> {
        let h = self.h;
        let result = match self.context {
            Context::Graph { object, host, .. } => {
                definitions::evaluate_host(h, object, host, input)?
            }
            Context::Dispatch { handlers, context } => {
                definitions::predicate(h, handlers, input, context)?
            }
            Context::Inspect => unreachable!(),
        };
        Ok(h.truth(result))
    }

    fn action(&self, input: V, path: V) -> Result<bool, V> {
        let child = self.execution(input, path)?;
        Ok(self.h.truth(graph::execute_instant(self.h, child, &[])?))
    }

    fn observe(&self, input: V, result: bool) -> Result<(), V> {
        if let Context::Graph { host, .. } = self.context {
            let observer = call::observe_condition(self.h, host)?;
            if !observer.is_nullish() {
                observer.invoke(self.h, host, &[input, V::bool(result)])?;
            }
        }
        Ok(())
    }
}

impl values::Reset for Tree<'_> {
    type Reason = V;
    fn reset(&self, input: V, path: V, reason: V) -> Result<(), V> {
        graph::reset(self.h, self.execution(input, path)?, &[reason]).map(drop)
    }
}

fn input_path(value: V) -> V {
    if value == V::U {
        k::CONDITION
    } else {
        value
    }
}

pub(super) fn condition_invokes_action(h: &Heap, input: V) -> R {
    values::invokes_action(
        &Tree {
            h,
            context: Context::Inspect,
        },
        input,
    )
    .map(V::bool)
}

pub(super) fn dispatch_condition(h: &Heap, handlers: V, input: V, context: V) -> R {
    let tree = Tree {
        h,
        context: Context::Dispatch { handlers, context },
    };
    values::evaluate(&tree, input, V::U).map(V::bool)
}

pub(super) fn evaluate(h: &Heap, object: V, input: V, consumer: V, path: V) -> R {
    values::evaluate(&Tree::graph(h, object, consumer), input, input_path(path)).map(V::bool)
}

pub(super) fn evaluate_input(h: &Heap, object: V, input: V, consumer: V, path: V) -> R {
    values::evaluate_input(&Tree::graph(h, object, consumer), input, path).map(V::bool)
}

pub(super) fn reset_evaluation(
    h: &Heap,
    object: V,
    input: V,
    consumer: V,
    reason: V,
    path: V,
) -> R {
    values::reset(
        &Tree::graph(h, object, consumer),
        input,
        input_path(path),
        reason,
    )?;
    Ok(V::U)
}

pub(super) fn evaluate_branch_condition(h: &Heap, object: V, input: V, consumer: V, path: V) -> R {
    let tree = Tree::graph(h, object, consumer);
    if tree.invokes(input)? {
        return values::evaluate(&tree, input, input_path(path)).map(V::bool);
    }
    // 纯条件自行消耗本次准入和反转标记，动作条件则由它的子图处理。
    let host = h.fixed(object, graph::HOST);
    let mode = read::result_mode(h, read::execution_policy(h, host)?)?;
    let allowed = call::can_execute(h, host)?.invoke(h, host, &[])?;
    let passed = h.truth(allowed) && values::evaluate(&tree, input, k::CONDITION)?;
    if mode == k::INVERT_NEXT_RESULT {
        write::result_mode(h, read::execution_policy(h, host)?, k::NORMAL)?;
        return Ok(V::bool(!passed));
    }
    Ok(V::bool(passed))
}

fn optional(h: &Heap, object: V, field: impl FnOnce(&Heap, V) -> R) -> R {
    if object.is_nullish() {
        Ok(V::U)
    } else {
        field(h, object)
    }
}

pub(super) fn blackboard_condition(h: &Heap, object: V, condition: V, context: V) -> R {
    let kind = read::kind(h, condition)?;
    let deps = h.fixed(object, executor::DEPENDENCIES);
    let operand = |input| resolve_action_value_operand(h, input, read::blackboard(h, context)?);
    let string = |input| {
        resolve_action_string_operand(h, input, optional(h, context, read::blackboard)?, V::U)
    };
    match kind {
        k::CONSTANT => read::value(h, condition),
        k::COMBAT_ACTIVE => Ok(V::T),
        k::STRING_EQUALS => Ok(V::bool(
            string(read::left(h, condition)?)? == string(read::right(h, condition)?)?,
        )),
        k::SKILL_HAS_HIT => {
            let skill = optional(h, context, read::skill_execution)?;
            let result = optional(h, skill, read::has_output_damage_battle)?;
            Ok(if result.is_nullish() { V::F } else { result })
        }
        k::CHARACTER_TYPE_IN => {
            let target = read::target(h, condition)?;
            let id = executor::character_id(h, object, &[target, context])?;
            if id == V::U {
                return Err(h.error(&format!(
                    "characterTypeIn target '{}' requires an entity identity",
                    h.string(target)
                )));
            }
            let reader = read::read_operator(h, deps)?;
            let operator = if reader.is_nullish() {
                V::U
            } else {
                h.bind_callback(reader, deps).invoke(h, &[id])?
            };
            let element = optional(h, operator, read::element)?;
            if element == V::U {
                return Err(h.error(&format!(
                    "characterTypeIn requires CharacterTable.charTypeId for '{}'",
                    h.string(id)
                )));
            }
            h.array_call(read::character_types(h, condition)?, "includes", &[element])
        }
        k::OPERATOR_ROLE_IN | k::OPERATOR_WEAPON_TYPE_IN => {
            let reader = read::read_operator(h, deps)?;
            if !h.truth(reader) {
                return Err(h.error(&format!("{} requires an operator registry", h.string(kind))));
            }
            if !h.truth(context) {
                return Err(h.error(&format!("{} requires an action context", h.string(kind))));
            }
            let id =
                executor::first_operator_id(h, object, &[read::target(h, condition)?, context])?;
            if id == V::U {
                return Ok(V::F);
            }
            let operator = h.bind_callback(reader, V::U).invoke(h, &[id])?;
            let role = kind == k::OPERATOR_ROLE_IN;
            let actual = if role {
                optional(h, operator, read::operator_role)?
            } else {
                optional(h, operator, read::weapon_type)?
            };
            if actual == V::U {
                return Ok(V::F);
            }
            let candidates = if role {
                read::roles(h, condition)?
            } else {
                read::weapon_types(h, condition)?
            };
            h.array_call(candidates, "includes", &[actual])
        }
        k::ACTION_VALUE_COMPARE => {
            if context == V::U {
                return Err(h.error("actionValueCompare requires a combat operation context"));
            }
            let left = operand(read::left(h, condition)?)?;
            let right = operand(read::right(h, condition)?)?;
            rule_bridge::compare(h, left, right, read::operator(h, condition)?, V::U)
        }
        k::DECK_ATTRIBUTE_COMPARE => {
            if read::read_deck_attributes(h, deps)? == V::U {
                return Err(h.error("deckAttributeCompare requires an operator registry"));
            }
            if !h.truth(context) {
                return Err(h.error("deckAttributeCompare requires an action context"));
            }
            let id =
                executor::first_operator_id(h, object, &[read::target(h, condition)?, context])?;
            if id == V::U {
                return Ok(V::F);
            }
            let reader = h.bind_callback(read::read_deck_attributes(h, deps)?, deps);
            let attributes = reader.invoke(h, &[id])?;
            if attributes == V::U {
                return Ok(V::F);
            }
            let value = |input: V| -> R {
                if input.is_str() {
                    h.get(attributes, input)
                } else {
                    Ok(V::num(h.num(operand(input)?) as f32 as f64))
                }
            };
            let left = value(read::left(h, condition)?)?;
            let right = value(read::right(h, condition)?)?;
            rule_bridge::compare(h, left, right, read::operator(h, condition)?, k::DOUBLE)
        }
        _ => {
            if context == V::U {
                return Err(h.error("probability requires a combat operation context"));
            }
            let probability = h.num(operand(read::probability(h, condition)?)?);
            values::probability(
                probability,
                || {
                    let source = read::probability_samples(h, deps)?;
                    if source == V::U {
                        return Err(
                            h.error("probability requires an explicit probability sample source")
                        );
                    }
                    let draw = executor::sample(h, object, &[source, context])?;
                    Ok(number(draw).unwrap_or(f64::NAN))
                },
                || {
                    let error = h.error("probability sample must be a finite value in [0, 1]");
                    h.define(error, k::NAME, k::RANGE_ERROR);
                    error
                },
            )
            .map(V::bool)
        }
    }
}
