# Developer guides

[Documentation](../README.md) · [Contributing](../../CONTRIBUTING.md) · [Agent instructions](../../AGENTS.md)

| Goal | Guide |
| --- | --- |
| Run checks, inspect coverage or prepare a release | [CI and releases](ci.md) |
| Understand the process and data lifetimes | [Architecture](architecture.md) |
| Find modules and add a chain | [Source layout](source-layout.md) |
| Change DAGs, read batching or provider budgets | [Scheduling](scheduling.md) |
| Inspect protocol accounting, discovery and conversion | [Integration and valuation reference](integrations.md) |
| Change durable snapshot formats or archive loading | [Historical storage and validation](history-storage.md) |
| Inspect endpoints, methods and request dependencies | [Network flows](network/README.md) |
| Profile local Solana workloads with checked protocol coverage | [Solana live benchmarks](solana-benchmarks.md) |
| Check live DeFi position coverage on other chains | [Local live benchmarks](public-benchmarks.md) |

Read the architecture and the relevant chain's call flow before changing collection behavior. Keep current quantities separate from discovery hints and preserve exact arithmetic, liabilities, receipt deduplication, state guards and atomic publication.

Development commands and test selection live in [CONTRIBUTING.md](../../CONTRIBUTING.md). Test fixtures and local mock services provide verification without live RPC credentials. Use the [user configuration guide](../user/configuration.md) for the supported file syntax, and the [CLI guide](../user/cli.md) when driving the executable from an agent.
