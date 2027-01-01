export const append = (parent, ...children) => parent?.append?.(...children.filter(child => child !== null && child !== undefined));

export const createElement = (tag, text = '', attrs = {}) => {
  const node = globalThis.document?.createElement?.(tag);
  if (!node) return null;
  if (text !== '') node.textContent = text;
  for (const [key, value] of Object.entries(attrs)) {
    if (key === 'className') node.className = value;
    else if (key === 'dataset' && node.dataset) Object.assign(node.dataset, value);
    else if (value !== undefined && value !== null) node.setAttribute?.(key, String(value));
  }
  return node;
};
