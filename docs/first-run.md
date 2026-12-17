# Audit a streaming benchmark with SQL

What did the timer count? Use a small CSV to check a benchmark before putting a number in a report. This example needs the [DuckDB CLI](databases/files.md) on your PATH and a local copy of gridpnt.

## Make a one-row fixture

Save this as `gemma.csv`. The last field is deliberately blank. The original streaming client counted chunks and did not save the server's completion token count.

```csv
run,state,ttft_s,stream_chunks,reported_chunks_s,completion_tokens
gemma-5090,cold,10.94,731,195.8,
```

## Inspect the input

```sh
gridpnt gemma.csv
```

Open the view named `gemma`. Check that the last column is empty. Press `:` to enter SQL, or run the same question directly from a shell.

```sh
gridpnt query run gemma.csv "SELECT run, ttft_s, round(stream_chunks / reported_chunks_s, 2) AS decode_s, completion_tokens FROM gemma"
```

The estimated streaming window is 3.73 seconds. The time to first content was 10.94 seconds. A null completion count means you cannot calculate token throughput from this row.

## Add a comparable run

Keep the prompt and generation limit constant. Record cold and warm runs separately. Save the server's token count and measured elapsed time in separate columns. If token accounting is unavailable, leave the count null. Preserve the raw CSV so someone else can rerun the query.

For an agent, start with [the available powers](agents.md) and grant only the access the task needs. A query that can read a file and an agent that can see returned cells are separate choices.
