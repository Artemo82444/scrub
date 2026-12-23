# Scrub

Scrub — безопасный очиститель и оптимизатор Windows 11 на Rust. Программа анализирует систему, освобождает место, проверяет автозагрузку и помогает обслуживать реестр с резервными копиями.

## Возможности

- безопасная очистка временных файлов и кэшей с перемещением в Корзину;
- поиск остатков программ и очистка безопасных записей реестра;
- автоматические `.reg`-бэкапы перед изменениями реестра;
- полный бэкап HKCU/HKLM перед общей очисткой;
- анализ автозагрузки, дисков, дубликатов и больших файлов;
- диагностика Windows, DISM/SFC, S.M.A.R.T., WinRE и HTML-отчёты;
- резервные точки восстановления, отчёт о батарее и проверка плана питания;
- русский и английский интерфейс, тёмная и светлая темы.

## Сборка

Требуется Rust stable и Windows 11.

```powershell
cargo build --release
.target\release\scrub.exe
```

## Безопасность

Scrub не удаляет выбранные данные напрямую: очистка требует подтверждения, пользовательские файлы отправляются в Корзину, а операции с реестром сопровождаются резервными копиями. Запускайте программу с правами администратора только когда это действительно необходимо.

## License

MIT — см. [LICENSE](LICENSE).

---

# Scrub (English)

Scrub is a native Rust desktop cleaner and Windows 11 optimizer.

## Features

- safe cleanup of temporary files and caches with Windows Recycle Bin support;
- leftover discovery and cautious registry cleanup;
- automatic `.reg` backups before registry changes;
- full HKCU/HKLM registry backup before general cleanup;
- startup, disk, duplicate-file and large-file analysis;
- Windows diagnostics, DISM/SFC, S.M.A.R.T., WinRE and HTML reports;
- restore points, battery reports and active power-plan checks;
- Russian and English UI with dark and light themes.

## Build

Requires stable Rust and Windows 11.

```powershell
cargo build --release
.\target\release\scrub.exe
```

## Safety

Scrub does not silently delete selected data: cleanup requires confirmation, user files are moved to the Recycle Bin, and registry changes are backed up. Run as administrator only when needed.

## License

MIT — see [LICENSE](LICENSE).
