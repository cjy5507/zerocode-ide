/* A name's colour in every language the editor's table reads (2026-12-23, the person: 「한색으로만 나와서」, 「전 언어」).
 *
 *   1. What is called or declared wears the function's colour and what names a type the type's, wherever they stand in
 *      the piece — by the grammar, or by the words around the name where the grammar only says it is one.
 *   2. A name those words do not settle — a field, a variable, an argument's label, an array's index, a page's own
 *      text, a line a command printed — wears neither: a wrong colour reads worse than none.
 *   3. A diff's line and an output's take them as a fence does.
 *
 * Every name here is made up.
 *
 *   WINDOW_SUITES='^conversation-code-names$' node ui/tests/window.mjs
 *   node ui/tests/conversation-code-names.mjs [--engine webkit] */
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";
import { chromium, createWindowServer, openWindowTestPage } from "./window-boot.mjs";
import { webkitType } from "./conversation-perf.mjs";

/* The fence's word, its code, and the names in it that are functions, types and neither. A type's name may wear
 * another role's colour where its grammar gives it one (`int`, `Integer`), or a call's where it is called. */
const PIECES = [
  ["csharp", `using Shop.Core;
[Route("api")]
public class Basket : Holder, ILoader<Item> where T : Entity
{
    public string Title { get; set; }
    [HttpGet]
    public async Task<Receipt> CountItems(int limit, Basket other, [FromBody] Item one)
    {
        var found = await AddAll<Item>(other.Title);
        if (found == null || !found.Any()) throw new EmptyBasketException("none");
        List<Item> kept = found.Where(x => x.Open).ToList();
        var cast = (Receipt)found; var made = new Shop.Core.Loader(found); Item[] all; Dictionary<string, List<Item>> map; Receipt? last = null;
        if (Enabled) return Pick(limit: Total, Total > 3 ? Title : Other);
        switch (kind) { case Colour.Red: break; }
        return Ok(kept);
    }
}`, "CountItems AddAll Any Where ToList Pick Ok", "Shop Core Loader Route Basket Holder ILoader Item Entity HttpGet Task Receipt FromBody EmptyBasketException List Dictionary Colour string int", "Title limit other one found kept x Open cast made all map last Enabled Total Other kind Red"],
  ["cs", "if (a < b && c > (d)) return total;\nTotal = total;\nvar isOpen = Total is null;", "", "", "a b c d total Total"],
  ["java", "import shop.core.Item;\n@GetMapping(\"/a\")\npublic class Basket extends Holder {\n  private int total;\n  public Receipt countItems(@Valid Basket other, int limit) {\n    List<Item> found = addAll(total);\n    return new Receipt(found).load(limit);\n  }\n}", "countItems addAll load", "Item GetMapping Basket Holder Receipt Valid List int", "shop core total other limit found"],
  ["kotlin", "import shop.core.Item\n@Composable\nclass Basket(val total: Int) : Holder() {\n  fun <T> countItems(limit: Int, onOpen: () -> Unit): Receipt {\n    val found: List<Item> = addAll(total)\n    items.map { it.name }\n    val one: T = pick(found)\n    return found.load(limit)\n  }\n}\nfun String.shout() = loud(this)\nfun List<Item>.sumUp(): Int = 3", "countItems onOpen addAll map pick load shout loud sumUp", "Item Basket Holder Receipt List Int String Unit T", "shop core total limit found name one it"],
  ["swift", "final class Basket: Holder {\n  let total: Int\n  func countItems<T>(limit: Int, by one: T) -> Receipt? {\n    let found: [Item] = addAll(total)\n    if items.isEmpty { return nil }\n    show(limit: total, colour: Colour.red)\n    return found.load(limit)\n  }\n}", "countItems addAll show load", "Basket Holder Receipt Item Int T Colour", "total limit one found items isEmpty red"],
  ["scala", "class Basket(total: Int) extends Holder {\n  def countItems[A](limit: Int, one: A): Receipt = {\n    val found: List[Item] = addAll(total)\n    found.map { x => x }\n    new Receipt(found).load(limit)\n  }\n}", "countItems addAll map load", "Basket Holder Receipt List Item Int A", "total limit one found x"],
  ["groovy", "class Basket extends Holder {\n  int total\n  Receipt countItems(int limit) {\n    def found = addAll(total)\n    println found\n    return new Receipt(found).load(limit)\n  }\n}\ntasks { clean() }", "countItems addAll println load tasks clean", "Basket Holder Receipt int", "total limit found"],
  ["dart", "class Basket extends Holder {\n  final int total;\n  Future<Receipt> countItems(int limit) async {\n    final found = await addAll(total);\n    final pick = (x) => x;\n    return found.load(limit);\n  }\n}", "countItems addAll pick load", "Basket Holder Future Receipt int", "total limit found x"],
  ["c", "typedef struct Basket { size_t total; } Basket;\nstatic uint32_t count_items(const Basket *basket, int limit) {\n    uint32_t sum = add_all(basket->total);\n    struct shelf *one = (*rows)->next;\n    if (sum<limit && limit>(sum)) printf(\"%u\", sum * limit);\n    return sum;\n}", "count_items add_all printf", "Basket shelf uint32_t size_t int", "total basket limit sum one rows next"],
  ["cpp", "class Basket : public Holder {\n public:\n  std::vector<Item> countItems(int limit) const {\n    auto found = addAll<Item>(total_);\n    auto one = (*rows)->second;\n    found.push_back(limit);\n    return std::move(found);\n  }\n};\nvoid Basket::reset() { total_ = 0; }", "countItems addAll push_back move reset", "Basket Holder std vector Item int", "limit found total_ one rows second"],
  ["objc", "@interface Basket : NSObject\n- (NSString *)titleFor:(NSInteger)limit;\n@end\n- (void)reload {\n  Receipt *found = addAll(limit);\n  [self.shelf setObject:Total forKey:Limit];\n  found = [[Receipt alloc] initWith:limit];\n  int one = rows[Total];\n}", "titleFor reload addAll setObject forKey alloc initWith", "Basket NSObject NSString NSInteger Receipt", "limit found shelf Total Limit one rows"],
  ["go", "type Basket struct { Total int }\nfunc (b *Basket) CountItems(limit int) (Receipt, error) {\n\tsum := addAll(b.Total)\n\tfmt.Println(sum)\n\ttidy := func(one int) int { return one }\n\treturn Receipt{Total: Sum}, load(limit)\n}", "CountItems addAll Println tidy load", "Basket Receipt int error", "Total b limit sum fmt Sum"],
  ["rust", "use shop::core::{Basket, Item};\nenum Colour { Red, Green(u8) }\nfn count_items<T: Clone>(limit: u32) -> Option<Vec<T>> {\n    let sum = add_all(limit);\n    println!(\"{}\", sum);\n    match one { Colour::Red => go(sum), _ => sum.checked_add(limit) }\n}", "count_items add_all println go checked_add", "Basket Item Colour Red Clone Option Vec T u32 u8", "limit sum one"],
  ["python", "@app.route(\"/a\")\n@cached\nclass Basket(Holder):\n    def count_items(self, limit: int = 3) -> dict[str, list[Item]]:\n        total = add_all(self.items)\n        rows = {\"a\": total, \"b\": MAX}\n        return self.load(rows[total:limit])", "route cached count_items add_all load", "Basket Holder int dict str list Item", "limit total items rows MAX"],
  ["javascript", "class Basket extends Holder {\n  countItems(limit) {\n    const sum = addAll(this.total);\n    log.write(sum, limit);\n    return new Receipt(sum).total;\n  }\n}\nfunction addAll(list) { return list.reduce(join); }\nconst later = async (one) => fetchOne(one);\nconst pick = { onOpen: () => 3, each: function () {}, kind: Colour.red };\n$(\"a\").hide();\nconst at = new maps.Marker(list);", "countItems addAll write reduce later fetchOne onOpen each $ hide", "Basket Holder Receipt Colour Marker", "limit sum total list join one pick kind red at maps"],
  ["jsx", "const Card = ({ title }) => {\n  const [open, setOpen] = useState(false);\n  return <Panel title={title}>Hello World foo(bar) Basket {count(open)}</Panel>;\n};", "Card useState count", "", "open Hello World foo bar Basket"],
  ["typescript", "@Component({ at: 1 })\ninterface Basket { total: number }\nclass Shop implements Seller {\n  onOpen = (one: Event): void => {};\n  countItems(limit: number, pick: (sum: string, by: Item) => void): Promise<Basket> {\n    const sum: Basket = addAll<{ a: string } | null>(this.total);\n    return new Receipt<Basket>(sum).load(limit);\n  }\n}\nexport const later = async (a: number): Promise<string> => fetchOne(a);", "Component onOpen countItems pick addAll load later fetchOne", "Basket Shop Seller Event Item Promise Receipt number string", "total one limit sum by a"],
  ["tsx", "function Card({ title }: Props): Element {\n  const [open, setOpen] = useState<Shape>(null);\n  return <Panel title={title}>{open}</Panel>;\n}", "Card useState", "Props Element Shape", "open"],
  ["vue", "<template>\n  <p>Hello World foo(bar) {{ count(total) }}</p>\n</template>\n<script>\nexport default { mounted() { this.loadAll(); const total = addAll(); } }\n</script>", "count mounted loadAll addAll", "", "Hello World foo bar total"],
  ["html", "<p>Hello World foo(bar) Basket</p>\n<script>\nfunction addAll(list) { return new Receipt(list).load(); }\n</script>", "addAll load", "Receipt", "Hello World foo bar Basket list"],
  ["php", "namespace Shop\\Core;\nclass Basket extends Holder {\n  public function countItems(int $limit, Item $one): Receipt {\n    $found = \\addAll($this->total);\n    return (new Receipt($found))->load(Str::of($limit));\n  }\n}\n$kinds = [Colour::Red => 3];", "countItems addAll load of", "Shop Core Basket Holder Item Receipt Str Colour int", "limit one found total"],
  ["ruby", "class Basket < Holder\n  attr_reader :total\n  def count_items(limit)\n    found = add_all(@total)\n    puts found\n    items.each do |item| item.save! end\n    left = limit - total\n    Receipt.new(found).load(limit) unless found\n  end\nend", "attr_reader count_items add_all puts each load", "Basket Holder Receipt", "found left"],
  ["crystal", "class Basket < Holder\n  def count_items(limit : Int32) : Receipt\n    found = add_all(@total)\n    puts found\n    Receipt.new(found).load(limit)\n  end\nend", "count_items add_all puts load", "Basket Holder Receipt Int32", "found limit"],
  ["bash", "count_items() {\n  local total=$(add_all 3)\n  FOO=1 cargo test --quiet basket | tee out.txt\n}\ncount_items 3 && ./run.sh one\nfor one in *.rs; do tidy \"$one\"; done\nnames=(\n  first\n  second\n)\nnpm run build \\\n  third fourth\ncase \"$kind\" in\n  fifth|sixth) ;;\nesac\ncat <<END\nplain words\nEND", "count_items add_all cargo tee run.sh tidy npm cat", "", "basket first second third fourth fifth sixth plain words"],
  ["console", "$ cargo test && just lint\nrunning 3 tests\nfoo(bar) printed\n$ git status\nOn branch main", "cargo just git", "", "running tests foo bar printed On branch main"],
  ["powershell", "function Start-Basket { param([string]$Title, [Item[]]$All) }\n$found = Get-ChildItem -Path $Title\n[Receipt]::Load($found)", "Load", "string Item Receipt", "found Title"],
  ["lua", "local shop = require \"shop\"\nfunction Basket.countItems(limit)\n  local found = addAll(limit)\n  print(found)\n  return found:load(limit)\nend\nBasket.pick = function(one) return one end", "require countItems addAll print load pick", "", "shop limit found one"],
  ["perl", "sub count_items {\n  my ($limit) = @_;\n  return Receipt->new($limit);\n}", "", "", "limit"],
  ["r", "count_items <- function(limit) {\n  found <- add.all(limit)\n  mean(found$total)\n}", "count_items add.all mean", "", "limit found total"],
  ["julia", "struct Basket\n  total::Int64\nend\nfunction count_items(limit::Int64)::Receipt\n  found = add_all(limit)\n  push!(found, limit)\n  Receipt(found)\nend", "count_items add_all", "Basket Int64 Receipt", "found limit"],
  ["haskell", "module Shop where\ndata Basket = Basket { total :: Int }\ncountItems :: Int -> Maybe Receipt\ncountItems limit = Just (addAll limit)", "countItems", "Basket Int Maybe Receipt", "limit"],
  ["elm", "type alias Basket = { total : Int }\ncountItems : Int -> Maybe Receipt\ncountItems limit =\n    Just (addAll limit)", "countItems", "Basket Int Maybe Receipt", "limit"],
  ["ocaml", "open Shop.Core\ntype basket = { total : int }\nlet total = 3\nlet count_items limit =\n  let found = List.map (fun one -> one) limit in\n  Receipt.load found\nlet rec go last = function [] -> last | _ -> last\nlet pick = fun x -> x", "count_items go pick", "Shop Core basket List Receipt", "total found limit one last x"],
  ["fsharp", "module Shop.Core\ntype Basket = { Total: int }\nlet mutable total = 0\nlet private countItems (limit: int) : Receipt =\n  let found = List.map (fun one -> one) limit\n  Receipt.Load(found)", "countItems Load", "Shop Core Basket Receipt List", "total found limit one"],
  ["sml", "structure Shop = struct\n  fun countItems (limit : int) = let val found = addAll(limit) in found end\nend", "countItems addAll", "Shop", "limit found"],
  ["scheme", "(define (count-items limit)\n  (let ((found (add-all limit)))\n    (car found)))", "count-items", "", "limit found"],
  ["coffee", "class Basket extends Holder\n  countItems: (limit) ->\n    found = addAll(limit)\n    alert found if limit\n    new Receipt(found).load(limit)\nfs = require 'fs'", "countItems addAll alert load require", "Basket Holder Receipt", "found limit fs"],
  ["haxe", "class Basket extends Holder {\n  public var total(default, null):Int;\n  public function countItems(limit:Int):Receipt {\n    var found = addAll(limit);\n    return new Receipt(found).load(limit);\n  }\n}", "countItems addAll load", "Basket Holder Receipt Int", "total found limit"],
  ["vb", "Public Class Basket\n  Dim rows(10) As Integer\n  Public Function CountItems(limit As Integer) As Receipt\n    Console.WriteLine(limit)\n    Return New Receipt(rows)\n  End Function\nEnd Class", "CountItems WriteLine", "Basket Receipt Integer", "rows limit"],
  ["pascal", "type TBasket = class\n  function CountItems(limit: Integer): TReceipt;\nend;\nfunction TBasket.CountItems(limit: Integer): TReceipt;\nbegin\n  Result := AddAll(limit);\nend;\nprocedure TBasket.Reload;", "CountItems AddAll Reload", "TBasket TReceipt Integer", "limit"],
  ["protobuf", "message Basket {\n  int32 total = 1;\n  repeated Item items = 2;\n}\nservice Shop { rpc CountItems(Basket) returns (Receipt); }", "CountItems", "Basket Item Receipt Shop int32", "total items"],
  ["sql", "INSERT INTO baskets(title, total) VALUES (tidy('x'), 3);\nSELECT b.title, shop.is_open(b.id) FROM baskets b JOIN shelves ON shelves(id) = b.id;", "tidy is_open", "", "baskets title total shelves b id"],
  ["fortran", "integer :: found(10)\nfound(1) = rows(2)\ncall show_all(found)", "show_all", "", "found rows"],
  ["verilog", "module basket(input clk, output reg [3:0] total);\n  counter one(.clk(clk));\n  always @(posedge clk) total <= add_all(total);\nendmodule", "add_all", "basket", "clk total"],
  ["vhdl", "entity basket is\n  port (clk : in std_logic);\nend basket;\ntotal(3) <= rows(2);", "", "std_logic", "clk total rows"],
  ["cobol", "       01 TOTAL PIC X(10).\n       MOVE ROWS(3) TO TOTAL.", "", "", "TOTAL ROWS X"],
  ["pug", "ul#basket\n  - var one = {two: total}\n  p Hello World foo(bar)", "", "", "two total Hello World foo bar"],
  ["yaml", "Basket: Total\non: foo(bar)", "", "", "Basket Total foo bar"],
  ["toml", "Basket = \"a\"\nfoo = 3", "", "", "Basket foo"],
  ["markdown", "Hello World foo(bar) Basket\n\n- new Basket", "", "", "Hello World foo bar Basket new"],
  ["gherkin", "Feature: count\n  Scenario: two\n    Given foo(bar) and new Basket", "", "", "foo bar new Basket"],
  ["http", "GET /a HTTP/1.1\nHost: example.com\n\nfoo(bar) Basket", "", "", "foo bar Basket"],
  ["dockerfile", "FROM node:20 AS build\nCOPY Basket Total", "", "", "Basket Total"],
];

/* One line of a diff, and one a search found: what they name, as a fence of the same line does. */
const ALONE = { file: "src/Basket.kt", line: "  fun countItems(limit: Int) = found.map { it.load(limit) }", wears: ["countItems", "map", "load"] };

export async function testConversationCodeNames(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    const seen = await page.evaluate(async ({ pieces, alone }) => {
      await ensureCodeColours();
      const host = document.createElement("div");
      host.className = "helper-said";
      document.body.append(host);
      const settle = async (idle) => {
        for (let at = 0; at < 400 && !idle(); at += 1) await new Promise((done) => setTimeout(done, 5));
      };
      const pres = pieces.map(([label, code]) => {
        const pre = document.createElement("pre");
        pre.className = "md-block";
        pre.dataset.language = label;
        pre.textContent = code;
        host.append(pre);
        return pre;
      });
      colourCodeIn(host);
      await settle(() => pres.every((pre) => pre.__codeColour !== "waiting"));
      // Every place a name stands in `node` as a word of its own, by the roles its letters wear.
      const rolesOf = (node, name) => {
        const roles = [...node.childNodes].flatMap((one) => Array(one.textContent.length).fill(one.nodeType === Node.TEXT_NODE ? "" : /-code-([a-z]+)/.exec(one.className)?.[1] ?? ""));
        const text = node.textContent;
        const word = /[\p{L}\p{N}_]/u;
        const places = [];
        for (let at = text.indexOf(name); at >= 0; at = text.indexOf(name, at + 1)) {
          if (word.test(text[at - 1] ?? "") || word.test(text[at + name.length] ?? "")) continue;
          places.push([...new Set(roles.slice(at, at + name.length))].join("+"));
        }
        return places;
      };
      const wrong = [];
      pieces.forEach(([label, code, functions, types, plain], at) => {
        const said = (names, good, kind) => {
          for (const name of names.split(" ").filter(Boolean)) {
            const places = rolesOf(pres[at], name);
            if (places.length === 0 || !places.every(good)) wrong.push(`${label} ${kind} ${name}: ${places.map((role) => role || "plain").join(", ") || "not there"}`);
          }
        };
        said(functions, (role) => role === "function", "function");
        said(types, (role) => role !== "", "type");
        said(plain, (role) => role !== "function" && role !== "type", "name");
        if (pres[at].textContent !== code) wrong.push(`${label}: the words changed`);
      });
      host.remove();

      const rows = document.createElement("div");
      rows.__diffPath = alone.file;
      rows.innerHTML = '<div><span class="diff-text"></span></div><div class="helper-tool-output"><div class="helper-tool-text"></div></div>';
      document.body.append(rows);
      const line = rows.querySelector(".diff-text");
      const output = rows.querySelector(".helper-tool-output");
      line.textContent = alone.line;
      queueDiffRows([line.parentElement]);
      dressToolOut(output, output.firstElementChild, `${alone.file}:7:${alone.line}`, () => ({ files: [], alone: true }));
      await settle(() => codeColour.queue.length === 0 && codeColour.job === null && !codeColour.asked);
      const found = Object.entries({ line, output: output.firstElementChild }).map(([where, node]) => [where, ...alone.wears.flatMap((name) => rolesOf(node, name))].join(" "));
      rows.remove();
      return { wrong, found };
    }, { pieces: PIECES, alone: ALONE });
    const named = PIECES.reduce((sum, piece) => sum + piece.slice(2, 4).join(" ").split(" ").filter(Boolean).length, 0);
    ok(`what is called, declared and typed wears its colour wherever it stands, and no other name does — ${named} names in ${PIECES.length} pieces`,
      seen.wrong.length === 0, seen.wrong.join("\n  "));
    ok("a diff's line and a line a search found name what a fence of them would",
      seen.found.join() === "line function function function,output function function function", seen.found.join("\n  "));
    ok("the page raised no errors", faults.length === 0, faults.join("\n"));
  } finally {
    await page.close();
  }
}

if (import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const engine = process.argv.includes("webkit") ? "webkit" : "chromium";
  const { files, origin } = await createWindowServer();
  const browser = await (engine === "webkit" ? webkitType() : chromium).launch({ headless: true });
  let failed = 0;
  try {
    await testConversationCodeNames(browser, origin, (said, pass, details = "") => {
      const told = !pass || process.env.PARITY_DETAILS === "1";
      console.log(`${pass ? "PASS" : "FAIL"} ${said}${told ? `\n  ${details}` : ""}`);
      if (!pass) failed += 1;
    });
  } finally {
    await browser.close();
    files.close();
  }
  if (failed) process.exitCode = 1;
}
