import { elementalAttachments } from '../compiled/reference.mjs';

export const literal = value => ({ kind: 'Number', value });
export const expr = v => v?.node?.expression ?? v;
export const pascal = s => s[0].toUpperCase() + s.slice(1);
export const elements = elementalAttachments.buffs.filter(
  d =>
    d.role?.kind === 'elementalAttachment' ||
    d.role?.kind === 'elementalBurst' ||
    d.role?.kind === 'compoundStatus',
);
export const elemental = (element, role) =>
  elements.find(d => d.role.kind === role && d.role.element === element);
