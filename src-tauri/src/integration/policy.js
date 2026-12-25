// FlClash Helper. Recheck the selected outbound whenever the subscription reloads.
function main(c) {
  const [target, alias, names, protocols, types, reserved, includes, filters, depth] = __SETTINGS__;
  const nodes = c.proxies || [], groups = c['proxy-groups'] || [];
  const providers = c['rule-providers'] || {};
  const has = (o, key) => Object.prototype.hasOwnProperty.call(o, key);
  if (typeof providers !== 'object' || Array.isArray(providers) ||
      names.some(name => has(providers, name)) ||
      nodes.concat(groups).some(item => item.name === alias)) {
    throw new Error('FlClash Helper: conflicting provider or outbound');
  }

  const seen = new Set(), safe = new Set();
  let valid = !Object.keys(c['proxy-providers'] || {}).length;
  for (const item of nodes.concat(groups)) {
    const n = item.name;
    if (typeof n !== 'string' || seen.has(n) || reserved.includes(n.toUpperCase()) ||
        /^REJECT-/i.test(n) || n.trim() !== n || !n || /[,\x00-\x1f\x7f]/.test(n)) valid = false;
    seen.add(n);
  }
  for (const node of nodes) {
    if (protocols.includes(node.type)) safe.add(node.name);
  }
  for (const g of groups) {
    if (has(g, 'use') || includes.some(k => has(g, k) && g[k] !== false)) valid = false;
  }
  for (let i = 0; valid && i < depth; i++) {
    const next = groups.filter(g =>
      !safe.has(g.name) && types.includes(g.type) && !filters.some(k => has(g, k)) &&
      Array.isArray(g.proxies) && g.proxies.length &&
      (!has(g, 'default-selected') || g.proxies.includes(g['default-selected'])) &&
      g.proxies.every(n => safe.has(n))
    );
    if (!next.length) break;
    for (const g of next) safe.add(g.name);
  }

  names.forEach((name, i) => {
    providers[name] = {
      type: 'file', behavior: i < 6 ? 'domain' : 'ipcidr', format: 'yaml', path: './' + name + '.yaml'
    };
  });
  c['rule-providers'] = providers;
  c['proxy-groups'] = groups.concat([{
    name: alias, type: 'select', proxies: [valid && safe.has(target) ? target : 'REJECT']
  }]);
  return c;
}
