Excalifont-Latin.woff2：Excalidraw 的手写字体 Excalifont 的拉丁子集，
取自 `@excalidraw/excalidraw` 0.18.1 的 `dist/prod/fonts/Excalifont/`（白板 MCP App 已依赖这个包）。

Excalifont 按 SIL Open Font License 1.1 发布（https://github.com/excalidraw/excalifont），
可以随软件分发、内嵌；不能单独售卖字体本身。

xiaolai/：Excalidraw 的中文手写体 Xiaolai（小赖字体 SC，Copyright © 2020 LXGW，
https://github.com/lxgw/kose-font），同样是 SIL Open Font License 1.1。
取自同一个包的 `dist/prod/fonts/Xiaolai/`：Excalidraw 把它拆成 209 片（按字频排、各带 unicode-range），
这里只拿覆盖 GB2312 全集（7445 字，含全角标点）的 38 片，约 2 MB；
`xiaolai.css` 照原来的 unicode-range 声明，用到哪片才下哪片，不在这些片里的生僻字落到系统楷体。
文件改名成 `Xiaolai-NN.woff2`（序号按 Excalidraw 里的顺序），内容没动。

ComicShanns-Latin.woff2、ComicShanns-Symbols.woff2：Excalidraw 的手写代码体 Comic Shanns（1.3.0），
取自同一个包的 `dist/prod/fonts/ComicShanns/`，只拿拉丁和符号两片，内容没动。
MIT 许可，全文在 `ComicShanns-LICENSE.txt`，分发时要一起带上。
