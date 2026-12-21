import { NativePorts } from './ports.mjs';
import { hasActionGraph, operationSwitch } from './actions.mjs';
import { snake } from './symbols.mjs';

const directory = 'src/core/combat/actions/';
const sources = {
  graph: 'src/core/compiler/compiledGraphData.ts',
  state: 'src/core/combat/state/foundationState.ts',
  execution: directory + 'actionBlackboardExecution.ts',
  board: directory + 'actionBlackboard.ts',
  executor: directory + 'actionBlackboardOperationExecutor.ts',
  actions: directory + 'actionGraphExecution.ts',
  dispatch: directory + 'combatOperationDispatch.ts',
};

const functions = {
  graph: {
    valueInputExpression: 'input',
    valueInputBlackboardKey: 'input',
    stringInputExpression: 'input',
    conditionInputExpression: 'input',
    conditionInvokesAction: 'input',
  },
  state: { createActionBlackboardState: 'values entity' },
  execution: {
    readActionBlackboard: 'state key',
    writeValue: 'state key value',
    assignActionBlackboard: 'state values',
    dynamicBlackboardTarget: 'state key',
    assignDynamicBlackboard: 'state key value',
    assignDynamicBlackboardUnconditionally: 'state key value',
    resolveBlackboardOperand: 'operand state',
    resolveActionOperand: 'operand read',
    resolveBlackboardExpression: 'expression read',
    copyBlackboardLayer: 'source entity defaults',
    createLocalBlackboardState:
      'parent initialValues inheritDirect entityInitialValues entityAssignments resolveOperand',
  },
  board: {
    limitValueCalculation: 'calculation depth',
    resolveActionStringOperand: 'operand blackboard identifier',
    resolveActionValueOperand: 'operand blackboard',
    readRequiredActionNumber: 'blackboard key',
    resolveSkillSettingFactor: 'operand blackboard',
  },
  executor: {
    evaluateActionValueCalculation: 'operation left right',
    evaluateActionValueOperation: 'operation oldValue operand',
    roundToEven: 'value',
    toUnityInt32: 'value',
  },
};

const classes = {
  ActionBlackboard: [
    'board',
    {
      getString: 'key',
      getNumber: 'key',
      getValue: 'key',
      getValueCalculation: 'key',
      setValueCalculation: 'key calculation',
      getArtsIntensityFactor: 'key',
      setArtsIntensityFactor: 'key factor',
      assignDynamic: 'key value',
      assignDynamicUnconditionally: 'key value',
    },
  ],
  ActionGraphExecution: [
    'actions',
    {
      evaluate: 'input consumer inputPath',
      evaluateInput: 'input consumer inputPath',
      evaluateBranchCondition: 'input consumer inputPath',
      resetEvaluation: 'input consumer reason inputPath',
    },
  ],
  ActionBlackboardOperationExecutor: ['executor', { evaluate: 'condition context' }],
};

/** 同一套图求值入口同时服务黑板、条件宿主和嵌套动作。缩小的领域内核可单独生成。 */
export class Values {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    const names = new Set([...emitter.info.classes.values()].map(c => c.name.name));
    this.operations = hasActionGraph(names);
    this.enabled = Object.keys(classes).every(name => names.has(name));
    this.bound = new Set();
  }

  method(f) {
    if (!this.enabled) return;
    const e = this.emitter;
    const check = ok => {
      if (!ok) e.fail(f.node, 'Review native value binding ' + f.name);
    };
    const bind = (name, names, ...extra) => {
      check(!f.local && !f.visitor && !this.bound.has(name));
      check(f.node.params.map(p => (p.left ?? p).name).join(' ') === names);
      this.bound.add(name);
      const params = ['h', ...extra, ...f.node.params.map((_, i) => `arg(args,${i})`)];
      return `values::${snake(name)}(${params.join(',')})`;
    };
    if (f.node.type === 'FunctionDeclaration') {
      if (f.outer === e.info.top) {
        const name = f.name.replace(/^roundToEven\d+$/, 'roundToEven');
        for (const [group, methods] of Object.entries(functions)) {
          if (sources[group] === f.source && Object.hasOwn(methods, name)) {
            check(!f.captures.length);
            return bind(name, methods[name]);
          }
        }
      } else if (
        f.source === sources.dispatch &&
        f.outer.name === 'bindCombatOperations' &&
        f.name === 'evaluate'
      ) {
        // 原方法递归引用自身，声明闭包会在 conditions 赋值前捕获其槽位。
        const i = f.captures.findIndex(sym => sym.name === 'conditions');
        check(i >= 0 && f.captures.every(sym => ['conditions', 'evaluate'].includes(sym.name)));
        const slot = `h.capture(_closure,${i})`;
        return bind(
          'dispatchCondition',
          'input context',
          f.captures[i].boxed ? `h.unbox(${slot})` : slot,
        );
      }
      return;
    }
    const cls = f.parentClass?.name.name;
    if (
      !['ClassMethod', 'ClassPrivateMethod'].includes(f.node.type) ||
      !Object.hasOwn(classes, cls)
    )
      return;
    const [group, members] = classes[cls];
    if (cls === 'ActionBlackboardOperationExecutor' && f.name === 'execute') {
      check(f.source === sources.executor);
      this.bound.add('blackboardOperation');
      const params = 'h,s,arg(args,0),arg(args,1)';
      const property = `values::store_property(${params})`;
      return operationSwitch(
        e,
        f,
        {
          modifyActionValue: `values::update(h,arg(args,0),arg(args,1),crate::battle::values::Calculation::Update)`,
          calculateActionValue: `values::update(h,arg(args,0),arg(args,1),crate::battle::values::Calculation::Expression)`,
          storeSourceAttributeValue: property,
          storeEntityPropertyValue: property,
          storeEventDamageValue: 'values::store_damage(h,arg(args,0),arg(args,1))',
        },
        `values::read_setting(${params})`,
      );
    }
    if (!Object.hasOwn(members, f.name)) return;
    check(f.source === sources[group] && !f.captures.length && !f.node.static);
    const name = cls === 'ActionBlackboardOperationExecutor' ? 'blackboardCondition' : f.name;
    return bind(name, members[f.name], 's');
  }

  emit() {
    if (!this.enabled) return '';
    const e = this.emitter;
    const required = [
      'getValue',
      'resolveActionValueOperand',
      'conditionInvokesAction',
      'dispatchCondition',
      'blackboardCondition',
      'blackboardOperation',
      'evaluate',
      'evaluateInput',
      'evaluateBranchCondition',
      'resetEvaluation',
    ];
    const missing = required.filter(name => !this.bound.has(name));
    if (missing.length) throw Error('Missing native value bindings ' + missing.join(', '));
    const global = name => {
      const sym = e.info.globals.find(s => s.name === name);
      if (!sym) throw Error('Missing graph definition ' + name);
      return e.read(sym);
    };
    const layer = e.layouts.record(['values', 'entity'].map(n => e.literal(n)));
    const calculation = e.layouts.record(
      ['operation', 'left', 'right', 'result'].map(n => e.literal(n)),
    );
    return (
      this.ports.emit('values', {
        read: `kind node expression key value parameter fallback blackboardKey entity values
          artsIntensityFactors valueCalculations multiplier operation left right result
          leftCalculation rightCalculation condition conditions executionPolicy resultMode
          blackboard skillExecution hasOutputDamageBattle target readOperator element characterTypes
          operatorRole weaponType roles weaponTypes operator readDeckAttributes probability probabilitySamples
          parameters entityProperties readSourceAttribute casterId buffSourceId buffOwnerId actionOwnerId
          property useFloor divisor base targetKey outputKey event payload items column storeKey enhance formula paramA paramB`,
        write: 'resultMode',
        call: 'getNumber getString getArtsIntensityFactor getValueCalculation assignDynamic setArtsIntensityFactor setValueCalculation canExecute evaluate observeCondition refreshCurrentBuffAttributeModifiers read',
        keys: `kind valueNode conditionNode constant parameter condition not any all
          checkActionResult artsIntensityFactors valueCalculations sourceKind sourceColumn sourceSkillId
          sourceSkillLevel sourceKey leftKey rightKey leftCalculation rightCalculation invertNextResult
          normal add multiply divide assign floor ceil roundToInt stringEquals skillHasHit combatActive
          characterTypeIn operatorRoleIn operatorWeaponTypeIn actionValueCompare deckAttributeCompare
          double name RangeError actionOwner storeSourceAttributeValue takeDamage takeCriticalDamage
          outputDamage outputCriticalDamage overflow specific PhysicalAndSpellInflictionEnhance finalNonConverted
          linear skillSetting unitEnhancementFactor`,
        classes: {
          ActionBlackboard: { source: sources.board, slots: '#state #observeRead' },
          ActionGraphExecution: {
            source: sources.actions,
            slots: 'host',
            methods: '#evaluation reset executeInstant',
          },
          ActionBlackboardOperationExecutor: {
            source: sources.executor,
            slots: 'dependencies',
            methods: '#characterId #firstEntityId #firstOperatorId #sample',
          },
        },
        functions: 'combineSkillSettingFactors',
      }) +
      `
    mod value_definitions {
      use super::*;
      pub const LAYER:u16=${layer};
      pub const CALCULATION:u16=${calculation};
      pub const INTENSITY:u16=${e.layouts.record(['multiplier', 'intensity', 'baseValue'].map(k => e.literal(k)))};
      pub const ATTRIBUTE:u16=${e.layouts.record(['kind', 'key'].map(k => e.literal(k)))};
      pub const REQUEST:u16=${e.layouts.record(['attribute', 'stage'].map(k => e.literal(k)))};
      ${
        this.operations
          ? 'pub(super) use super::operations::{evaluate_host,predicate};'
          : `pub fn evaluate_host(h:&Heap,_graph:V,o:V,input:V)->R {
        values_ports::call::evaluate(h,o)?.invoke(h,o,&[input])
      }
      pub fn predicate(h:&Heap,handlers:V,input:V,context:V)->R {
        let group=h.get(${global('conditionOwners')},values_ports::read::kind(h,input)?)?;
        let receiver=h.get(handlers,group)?;
        values_ports::call::evaluate(h,receiver)?.invoke(h,receiver,&[input,context])
      }`
      }
    }`
    );
  }
}
