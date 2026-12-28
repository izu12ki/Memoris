// テストの型のため。env と exports が、この Worker のものになる
declare namespace Cloudflare {
  interface GlobalProps {
    mainModule: typeof import("../src/index");
    durableNamespaces: "Notes";
  }
}
