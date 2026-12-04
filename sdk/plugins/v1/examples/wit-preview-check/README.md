# Verificação de preview com WIT

Este exemplo gera os bindings Rust a partir do [contrato WIT do SDK](../../wit/preview.wit). O guest recebe a miniatura do asset escolhido pelo host, lê os marcadores RIFF e WebP e devolve os oito bytes ao host de teste. O [world de conformidade](../../wit/preview-check.wit) define esse ponto de entrada. O projeto usa um recurso opaco que o Rust libera ao sair da função, inclusive quando uma leitura falha. [Referência de recursos WIT em Rust](https://component-model.bytecodealliance.org/language-support/using-wit-resources/rust.html)

## Compilar e testar

Use Rust 1.87 ou posterior e Node.js 24. Na pasta deste exemplo, execute os comandos com o mesmo toolchain Rust para instalar o alvo e compilar.

```text
rustup target add wasm32-unknown-unknown
cargo build --locked --release --target wasm32-unknown-unknown
npm ci --ignore-scripts
npm test
```

O teste transforma o módulo Rust em componente e grava `target/wasm32-unknown-unknown/release/preview-check.component.wasm`. O host de teste usa os bindings JavaScript gerados para fornecer a miniatura em memória. A suíte confere a interface de preview importada, as duas leituras, a liberação do recurso, os resultados de erro e a rejeição de uma resposta incompleta. [Instanciação com Jco](https://bytecodealliance.github.io/jco/transpiling.html#instantiation)

A prova nativa do Mundam usa o mesmo componente com a ABI experimental `wit-preview-check-v1`. O ensaio integra o pacote assinado ao broker no processo supervisionado. A qualificação para distribuição e a fila de produção continuam em desenvolvimento. [Formato dos pacotes Mundam](../../package-format.md)

Após gerar o componente, é possível executar os testes do auxiliar independente a partir da raiz do repositório com Rust 1.90 ou posterior.

```text
cargo test --locked --manifest-path sdk/plugins/runtime-probe/Cargo.toml --features component-proof --test component -- --include-ignored --test-threads=1
```

## Prova da saída de histograma

O mesmo projeto pode gerar um componente `wit-image-histogram-v1` com contagens determinísticas. O guest consulta os marcadores do preview e devolve três séries RGB para exercitar o formato e a persistência.

Com as dependências JavaScript instaladas, execute na pasta do exemplo.

```text
cargo build --locked --release --target wasm32-unknown-unknown --features histogram-fixture --target-dir target/histogram-fixture
node --test histogram.test.mjs
```

O ensaio grava `image-histogram.component.wasm` junto ao módulo compilado dentro de `target/histogram-fixture/wasm32-unknown-unknown/release/`.

## Worker de histograma de referência

O recurso `histogram-reference` gera um componente para o mesmo world WIT. Ele lê a miniatura WebP concedida pelo host em blocos de até 64 KiB, fecha o recurso e decodifica até 330 × 330 pixels. As três séries têm 256 posições e contam cada pixel nas posições correspondentes aos seus canais RGB. O canal alfa não altera a contagem. Miniaturas que excedem o limite, WebP animado ou conteúdo inválido retornam um erro de faixa do contrato. Os valores descrevem a miniatura processada pelo Mundam.

Com as dependências JavaScript instaladas, execute na pasta do exemplo.

```text
cargo test --locked --features histogram-reference
cargo build --locked --release --target wasm32-unknown-unknown --features histogram-reference --target-dir target/histogram-reference
node --test histogram-reference.test.mjs
```

O teste gera `image-histogram-reference.component.wasm` em `target/histogram-reference/wasm32-unknown-unknown/release/`. O componente deve caber no limite de 256 KiB do host e importar somente a interface versionada de preview.

A partir da raiz do repositório, o teste abaixo exercita o auxiliar otimizado sob LPAC no Windows x64. O ensaio gera um WebP sintético de 330 × 330 no próprio teste e compara cada posição das três séries com a distribuição conhecida.

```text
cargo test --locked --manifest-path sdk/plugins/runtime-probe/Cargo.toml --release --target x86_64-pc-windows-msvc --features component-proof --test component webp_histogram_fits_the_production_lpac_budget -- --ignored
```

### Pacote para o Inspector

O [manifesto de exemplo](manifest.json) vincula a seção `histogram` ao resultado `imageHistogram` para uma seleção individual. Essa declaração usa o worker `wit-image-histogram-v1` do próprio pacote e requer leitura da seleção, dos resultados próprios e da miniatura. A concessão opcional de execução após publicação de miniaturas permite cálculo em segundo plano. Com a concessão opcional desmarcada, o usuário pode calcular para a imagem selecionada pelo botão no Inspector.

Para empacotar, prepare um diretório de autoria com uma cópia do manifesto, seu PNG no caminho declarado em `icon` e o componente gerado no arquivo `worker.wasm`. Ajuste o namespace e o ID para a identidade de autoria usada no teste. Use a CLI do SDK para validar o manifesto, assinar o pacote e conferir o resultado com o fingerprint do editor. O estado persistido da aplicação vincula os resultados ao pacote, à imagem e à revisão da miniatura. [Formato do pacote](../../package-format.md)

O Inspector usa o título declarado e renderiza as três séries com a mesma escala. O controle **Intensity level** percorre os valores de 0 a 255 e fornece a contagem de cada canal em texto.
