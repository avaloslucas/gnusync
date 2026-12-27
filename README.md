<div align="center">
  <img src="assets/banner.svg" alt="GNUSync — Google Drive en tiempo real para Linux" width="100%" />

  <br/><br/>

  [![Español](https://img.shields.io/badge/🇪🇸_Español-Activo-0d9488?style=for-the-badge)](README.md)
  [![English](https://img.shields.io/badge/🇬🇧_English-Read_in_English-1e293b?style=for-the-badge)](README.en.md)
  [![Descargar Linux](https://img.shields.io/badge/📦_Descargar_.AppImage-16a34a?style=for-the-badge)](https://github.com/avaloslucas/gnusync/releases/latest)

  <br/>
  <a href="https://github.com/avaloslucas/gnusync/releases/latest"><img src="https://img.shields.io/github/v/release/avaloslucas/gnusync?style=flat-square&color=0d9488&label=release" alt="Release" /></a>
  <img src="https://img.shields.io/badge/Idioma-Español_&_English-334155?style=flat-square" alt="ES/EN" />
  <img src="https://img.shields.io/badge/Privacidad-100%25_Local-0f766e?style=flat-square" alt="100% Local" />
</div>

---

# GNUSync (v0.2.0)

**Sincronizá tus carpetas de Google Drive en tiempo real en Linux, igual que iCloud o Google Drive de escritorio.** Viene listo en un único archivo `.AppImage`, en **Español e Inglés**, sin depender de servidores intermediarios ni telemetría.

## ✨ Novedades de la última versión (v0.2.0)

- **Mayor estabilidad y seguridad en el motor de sincronización:** cancelación inmediata y priorizada (`biased` en `tokio::select!`) en `engine.rs`, protección anti *path-traversal* en el actualizador (`updater.rs`) y auditoría integral de seguridad y concurrencia en todo el backend Rust (`safety.rs`, `watcher.rs`, `drive_poller.rs`, `auth.rs`, `remote.rs`, `tray.rs`, `instance.rs`).
- **Interfaz más ágil y limpia:** validación robusta de fechas y temporizadores, reducción de re-renders y mejoras de estabilidad en todas las vistas y modales.
- **Empaquetado `.AppImage` incremental:** reutilización inteligente de `GNUSync.AppDir` y modos `--fast` / `--full` en `scripts/build-appimage.sh`.

## ¿Por qué usar GNUSync?

- **Sincronización continua y transparente:** editás un archivo en tu carpeta local y se refleja automáticamente en Google Drive (y viceversa).
- **Escudo anti-borrado:** protege tus archivos ante eliminaciones masivas accidentales y permite resolver conflictos sin perder datos.
- **Bilingüe y nativo en escritorio:** ícono en la bandeja del sistema (*system tray*), notificaciones nativas y cambio instantáneo entre **Español e Inglés**.
- **Privacidad total:** tus credenciales OAuth y tokens se guardan únicamente en tu equipo (GNOME Keyring); GNUSync conecta directo tu PC con tu cuenta de Google Drive.

## Cómo instalarlo en 3 pasos (Linux)

1. Descargá `GNUSync_0.2.0_amd64.AppImage` desde **[Último Release (v0.2.0)](https://github.com/avaloslucas/gnusync/releases/latest)**.
2. Dale permiso de ejecución y abrilo:
   ```bash
   chmod +x GNUSync_0.2.0_amd64.AppImage
   ./GNUSync_0.2.0_amd64.AppImage
   ```
3. Desde la app (o usando **[appimage-setup](https://github.com/avaloslucas/appimage-setup)**) podés integrarlo al menú de aplicaciones y actualizarlo automáticamente con verificación **SHA-256**.

<details>
<summary><b>🛠️ Compilación desde el código fuente (desarrolladores)</b></summary>

Construido con **Rust + Tauri v2**, **React + TypeScript + Tailwind CSS** y sidecar oficial de **rclone** (con runtime `libfuse3`).

```bash
# 1. Instalar dependencias JS/TS
npm install

# 2. Descargar y verificar por SHA256 el sidecar oficial de rclone
npm run fetch-rclone

# 3. Ejecutar en modo desarrollo
npm run tauri dev

# 4. Construir el .AppImage final en dist-appimage/
npm run build:appimage
```

</details>

## ❤️ Apoyar el proyecto

Si este proyecto te resultó útil y querés colaborar con su desarrollo continuo, podés hacer una contribución voluntaria:

[![Contribuir con PayPal](https://img.shields.io/badge/Contribuir_con_PayPal-00457C?style=for-the-badge&logo=paypal&logoColor=white)](https://paypal.me/lavalos84)

## Licencia

© 2026 Dr. Lucas Serafín Ávalos. **Todos los derechos reservados.** Ver el archivo [LICENSE](LICENSE) para más detalles.
