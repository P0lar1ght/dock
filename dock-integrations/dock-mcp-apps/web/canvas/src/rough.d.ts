declare module "roughjs/bundled/rough.esm.js" {
  import type { RoughGenerator } from "roughjs/bin/generator";
  const rough: { generator: () => RoughGenerator };
  export default rough;
}
