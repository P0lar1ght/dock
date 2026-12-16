// 声波里的字：半角片假名为主（黑客帝国那种），夹平假名、韩文字母、拉丁大写、数字、符号和少量汉字。

const KATAKANA = "ｦｱｲｳｴｵｶｷｸｹｺｻｼｽｾｿﾀﾁﾂﾃﾄﾅﾆﾇﾈﾉﾊﾋﾌﾍﾎﾏﾐﾑﾒﾓﾔﾕﾖﾗﾘﾙﾚﾛﾜﾝ";
const HIRAGANA = "あえかくすつねのふみゆりをん";
const HANGUL = "ㄱㄴㄷㄹㅁㅂㅅㅇㅈㅊㅋㅌㅍㅎ";
const LATIN = "ABCDEFHKLMNRTVXZ";
const DIGITS = "0123456789";
const SYMBOLS = "∆∑Ω≡±×¦§¤※◊λψΞΦ∂∇∞⊕";
const HAN = "電脳声波光影夢界零壹語音字言雨風雲星海心意流";

/** 按权重摊开：片假名最多，汉字点缀。 */
const POOL = [...KATAKANA.repeat(3), ...HIRAGANA, ...HANGUL, ...LATIN, ...DIGITS.repeat(2), ...SYMBOLS, ...HAN];

export function randomGlyph(): string {
  return POOL[Math.floor(Math.random() * POOL.length)];
}

/** 片假名照电影里那样一部分左右翻过来画。 */
export function mirrorable(glyph: string): boolean {
  return KATAKANA.includes(glyph);
}
