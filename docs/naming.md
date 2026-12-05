# Project and coin names: candidates and collision checks

Status: **Project name decided: WeyaChain** (the repository, crate `weyachain`, binary `weyachain-node`). The coin name and ticker are still open; the chain ID prefix `brc` and the `BLOCKCHAIN-CORE-*` domain-separation tags are kept as-is until the genesis is regenerated. The candidate checks below were performed on 2026-12-04.

## How the checks were performed
- **crates.io / npm:** Registry APIs were queried directly (HTTP 404 = available, 200 = taken).
- **GitHub:** Queried through the username/organization API. Repository search hit a rate limit and returned no results.
- **Domains (.com/.org):** Queried through RDAP (rdap.org); 200 = registered.
- **Ticker and brand:** Only one general web search was performed (for Kervan/KRV and the other names). This was not comprehensive.

## Results

| Name | Meaning | crates.io | npm | GitHub user/org | .com / .org | Suggested ticker |
|---|---|---|---|---|---|---|
| Kervan | Turkish for caravan: nodes traveling together | available | taken (placeholder package) | taken | registered / registered | KRV |
| Menzil | Turkish for stopover or destination; also means range | available | available | taken | registered / registered | MNZ |
| Pusula | Turkish for compass | available | taken (placeholder package) | taken | registered / registered | PSL |
| Obruk | Turkish for sinkhole | available | available | taken | registered / registered | OBR |
| Yayla | Turkish for highland pasture | available | available | taken | registered / registered | YYL |
| Hasat | Turkish for harvest (a mining association) | available | available | **available** | registered / registered | HST |
| Bozkır | Turkish for steppe | available | available | taken | registered / registered | BZK |

Notes:
- The GitHub and domain results marked "taken" above indicate only that they are registered, not that someone else is actively using the name. The account/domain contents were not checked.
- **.io could not be checked.** rdap.org returned 404 even for a known registered .io domain (google.io), so .io results are unreliable and were omitted from the table.
- **Ticker collisions:** A search for "Kervan/KRV" found no coin with the KRV ticker. The closest matches were Krav (KRAV), Karavan (KRVN), and Kerven (KERVEN). A combined search for Menzil, Obruk, Hasat, Yayla, and Pusula found no coins/tokens, but the search was broad and weak; no results does not mean none exist. The other tickers (MNZ, PSL, OBR, YYL, HST, BZK) were not searched individually.
- **Brand:** These are all common Turkish words. Pusula, Kervan, Yayla, and Hasat are widely used in everyday product/company names (food, software, insurance, etc.); Obruk and Menzil less so. No trademark database was searched.

## Unchecked items and follow-up searches
- Brand: Search TÜRKPATENT (turkpatent.gov.tr) and the WIPO Global Brand Database for each name in classes 9, 36, and 42; also search EUIPO TMview.
- Ticker: Search each ticker on CoinMarketCap and CoinGecko; also search `"<name> coin"`, `"<name> token"`, and `"<name> blockchain"`.
- .io and other extensions: Query directly through a registrar (e.g. Namecheap or Cloudflare Registrar); also check `.xyz`, `.network`, and `.chain`.
- GitHub: Check `github.com/<name>` to see whether those accounts are active or empty; search repositories for `"<name>" blockchain` while signed in.
- Social accounts: Check the name on X, Telegram, Discord, and Reddit.
- Domain owners: Use RDAP/WHOIS to see whether registered domains are for sale.

## Recommendation
None of the candidates has an available `.com` or `.org` domain, so the decision should rely on other criteria.

1. **Menzil:** Clear on crates.io and npm, with no ticker collisions found; its meaning ("destination/stopover") suits the project. The cleanest package-name space, with relatively low brand risk.
2. **Kervan:** The strongest meaning ("nodes traveling together," evoking a network) and a name the user has already mentioned. Its npm and GitHub names are taken, and it is a common word, giving it the highest trademark-collision risk. If selected, consider a compound name such as `kervan-core` for crates.io and npm, and verify a ticker other than "KRV".
3. **Hasat:** The only candidate with an available GitHub name; its mining association is appealing. Common-use domain and trademark risks remain.

Pusula, Yayla, Bozkır, and Obruk are weaker candidates: they are either very common or have little semantic connection to the project.

Recommendation: run the brand and ticker searches above for **Menzil** and **Kervan** first, then decide. The project owner makes the final naming decision.
