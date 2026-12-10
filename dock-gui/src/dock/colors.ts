// 两套主题的颜色（设置 › 外观 › 主题）：写成 CSS 的 light-dark(浅, 深)，跟着 <html> 的
// color-scheme 自己变。内联样式、SVG 的 fill / stroke 属性都认，换主题不用重渲染组件。
// 只能交给 CSS 的地方用（不能喂给 canvas 2D、也不能拿来算颜色）。

/** 浅色 / 深色各一个值。 */
export const ld = (light: string, dark: string) => `light-dark(${light}, ${dark})`;

const LIGHT_DARK = /^light-dark\((#[0-9a-fA-F]{6,8}), (#[0-9a-fA-F]{6,8})\)$/;

/** 颜色加两位十六进制透明度（如 "55"）：light-dark 的两边各加；普通 #rrggbb 直接接上。 */
export function withAlpha(color: string, aa: string): string {
  const m = LIGHT_DARK.exec(color);
  if (m) return ld(m[1].slice(0, 7) + aa, m[2].slice(0, 7) + aa);
  return /^#[0-9a-fA-F]{6}/.test(color) ? color.slice(0, 7) + aa : color;
}
