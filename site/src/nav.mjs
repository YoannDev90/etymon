export default [
  {
    label: "Start here",
    translations: {"fr": "Commencer ici", "es": "Empieza aquí", "zh": "开始", "zh-CN": "开始"},
    items: [
      { label: "What is etymon?", translations: {"fr": "Qu'est-ce qu'etymon ?", "es": "¿Qué es etymon?", "zh": "什么是 etymon？", "zh-CN": "什么是 etymon？"}, slug: "index" },
      { label: "Install", translations: {"fr": "Installer", "es": "Instalar", "zh": "安装", "zh-CN": "安装"}, slug: "start/install" },
      { label: "Your first repository", translations: {"fr": "Votre premier dépôt", "es": "Tu primer repositorio", "zh": "你的第一个仓库", "zh-CN": "你的第一个仓库"}, slug: "start/first-repository" },
      { label: "Everyday workflow", translations: {"fr": "Flux de travail quotidien", "es": "Flujo de trabajo diario", "zh": "日常工作流程", "zh-CN": "日常工作流程"}, slug: "start/everyday-workflow" },
    ],
  },
  {
    label: "Concepts",
    translations: {"fr": "Concepts", "es": "Conceptos", "zh": "概念", "zh-CN": "概念"},
    items: [
      { label: "Objects and identity", translations: {"fr": "Objets et identité", "es": "Objetos e identidad", "zh": "对象和身份", "zh-CN": "对象和身份"}, slug: "concepts/objects" },
      { label: "The operation log", translations: {"fr": "Le journal des opérations", "es": "El registro de operaciones", "zh": "操作日志", "zh-CN": "操作日志"}, slug: "concepts/log" },
      { label: "Branches and refs", translations: {"fr": "Branches et références", "es": "Ramas y referencias", "zh": "分支和引用", "zh-CN": "分支和引用"}, slug: "concepts/refs" },
      { label: "Workspaces", translations: {"fr": "Espaces de travail", "es": "Espacios de trabajo", "zh": "工作区", "zh-CN": "工作区"}, slug: "concepts/workspaces" },
      { label: "The semantic index", translations: {"fr": "L'index sémantique", "es": "El índice semántico", "zh": "语义索引", "zh-CN": "语义索引"}, slug: "concepts/semantic-index" },
    ],
  },
  {
    label: "Guides",
    translations: {"fr": "Guides", "es": "Guías", "zh": "指南", "zh-CN": "指南"},
    items: [
      { label: "Import and export Git", translations: {"fr": "Importer et exporter Git", "es": "Importar y exportar Git", "zh": "导入和导出 Git", "zh-CN": "导入和导出 Git"}, slug: "guides/git" },
      { label: "Read the code map", translations: {"fr": "Lire la carte du code", "es": "Leer el mapa del código", "zh": "阅读代码图", "zh-CN": "阅读代码图"}, slug: "guides/code-map" },
      { label: "Search and navigate the map", translations: {"fr": "Rechercher et naviguer dans la carte", "es": "Buscar y navegar por el mapa", "zh": "搜索和导航代码图", "zh-CN": "搜索和导航代码图"}, slug: "guides/map-search" },
      { label: "Review a change", translations: {"fr": "Examiner un changement", "es": "Revisar un cambio", "zh": "审查更改", "zh-CN": "审查更改"}, slug: "guides/review" },
      { label: "Run the daemon", translations: {"fr": "Exécuter le daemon", "es": "Ejecutar el daemon", "zh": "运行守护进程", "zh-CN": "运行守护进程"}, slug: "guides/daemon" },
      { label: "Content-addressed storage", translations: {"fr": "Stockage adressé par le contenu", "es": "Almacenamiento direccionado por contenido", "zh": "内容寻址存储", "zh-CN": "内容寻址存储"}, slug: "guides/cas" },
      { label: "Backup, restore and verify", translations: {"fr": "Sauvegarder, restaurer et vérifier", "es": "Copia de seguridad, restauración y verificación", "zh": "备份、恢复和验证", "zh-CN": "备份、恢复和验证"}, slug: "guides/backup-restore" },
      { label: "Garbage collection and repacking", translations: {"fr": "Collecte des déchets et recompactage", "es": "Recolección de basura y reempaquetado", "zh": "垃圾回收与重新打包", "zh-CN": "垃圾回收与重新打包"}, slug: "guides/gc-repack" },
    ],
  },
  {
    label: "Command reference",
    translations: {"fr": "Référence des commandes", "es": "Referencia de comandos", "zh": "命令参考", "zh-CN": "命令参考"},
    items: [
      { label: "Command overview", translations: {"fr": "Présentation des commandes", "es": "Descripción general de los comandos", "zh": "命令概述", "zh-CN": "命令概述"}, slug: "reference/cli" },
      { label: "Plumbing commands", translations: {"fr": "Commandes de bas niveau", "es": "Comandos de bajo nivel", "zh": "底层命令", "zh-CN": "底层命令"}, slug: "reference/plumbing" },
      { label: "JSON output", translations: {"fr": "Sortie JSON", "es": "Salida JSON", "zh": "JSON 输出", "zh-CN": "JSON 输出"}, slug: "reference/json" },
      { label: "Environment variables", translations: {"fr": "Variables d'environnement", "es": "Variables de entorno", "zh": "环境变量", "zh-CN": "环境变量"}, slug: "reference/environment" },
    ],
  },
  {
    label: "Contributing",
    translations: {"fr": "Contribution", "es": "Contribuir", "zh": "贡献", "zh-CN": "贡献"},
    items: [
      { label: "Build and test", translations: {"fr": "Compiler et tester", "es": "Compilar y probar", "zh": "构建和测试", "zh-CN": "构建和测试"}, slug: "contributing/build-test" },
      { label: "Release process", translations: {"fr": "Processus de publication", "es": "Proceso de publicación", "zh": "发布流程", "zh-CN": "发布流程"}, slug: "contributing/release" },
      { label: "Documentation and wiki", translations: {"fr": "Documentation et wiki", "es": "Documentación y wiki", "zh": "文档和 wiki", "zh-CN": "文档和 wiki"}, slug: "contributing/docs-wiki" },
    ],
  },
];
