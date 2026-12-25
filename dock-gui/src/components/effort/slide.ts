// 滑杆的手感：靠近一格会被吸住，松手弹回最近那格。位置用格数算（0 = 最左那格）。不碰 DOM。

export const clamp = (v: number, lo = 0, hi = 1) => Math.min(hi, Math.max(lo, v));
export const mix = (a: number, b: number, u: number) => a + (b - a) * u;
export const smooth = (u: number) => u * u * (3 - 2 * u);

export class Slide {
  /** 现在在哪、要去哪、多快。 */
  v: number;
  to: number;
  vel = 0;
  held = false;
  /** 正压着哪一格；`hit` / `top` 是上一次换格、上一次到顶的时刻（画回弹和爆开用）。 */
  index: number;
  hit = -9;
  top = -9;

  heats: readonly number[];

  constructor(heats: readonly number[], index: number) {
    this.heats = heats;
    this.index = this.v = this.to = clamp(index, 0, this.last);
  }

  get last(): number {
    return Math.max(0, this.heats.length - 1);
  }

  /** 两格之间平滑过渡的热度。 */
  get heat(): number {
    if (this.last === 0) return this.heats[0] ?? 0;
    const i = clamp(Math.floor(this.v), 0, this.last - 1);
    return mix(this.heats[i], this.heats[i + 1], smooth(clamp(this.v - i)));
  }

  /** 换了一组档位（切模型）：直接站过去，不从旧位置滑。 */
  reset(heats: readonly number[], index: number) {
    this.heats = heats;
    this.index = this.v = this.to = clamp(index, 0, this.last);
    this.vel = 0;
  }

  /** 手指在 `x` 格：离哪格近就往哪格粘。 */
  drag(x: number) {
    const near = Math.round(x);
    const d = x - near;
    this.to = clamp(near + (Math.sign(d) * Math.abs(d * 2) ** 2.2) / 2, 0, this.last);
    this.held = true;
  }

  /** 松手，回停在第几格。 */
  drop(): number {
    this.held = false;
    return (this.to = Math.round(this.to));
  }

  go(index: number) {
    this.to = clamp(index, 0, this.last);
  }

  /** 走一步；回还在不在动。 */
  step(dt: number, now: number): boolean {
    const [k, damp] = this.held ? [420, 34] : [150, 15];
    const h = dt / 4;
    for (let i = 0; i < 4; i++) {
      this.vel += ((this.to - this.v) * k - this.vel * damp) * h;
      this.v += this.vel * h;
    }
    this.v = clamp(this.v, -0.08, this.last + 0.08);
    if (Math.abs(this.to - this.v) < 0.002 && Math.abs(this.vel) < 0.02) {
      this.v = this.to;
      this.vel = 0;
    }
    this.mark(now);
    return this.v !== this.to || now - this.hit < 0.6 || now - this.top < 1;
  }

  /** 减少动效：一步到位。 */
  jump() {
    this.v = this.to;
    this.vel = 0;
    this.index = Math.round(this.v);
  }

  private mark(now: number) {
    const i = clamp(Math.round(this.v), 0, this.last);
    if (i === this.index) return;
    this.index = i;
    this.hit = now;
    if (i === this.last && this.last > 0 && this.heats[i] >= 0.6) this.top = now;
  }
}
