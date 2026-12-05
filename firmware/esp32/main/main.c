/*
 * WifiDiver-Zusatzempfänger (ESP32 mit BLE, ESP32-C5/C6/H2 zusätzlich 802.15.4).
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Protokoll über USB-Serial-JTAG, eine Textzeile pro Meldung (Zeilen ohne „WD “ ignoriert der Host):
 *   Gerät → Host
 *     WD I chip=<name> fw=<ver> caps=ble[,154]
 *     WD B <t_us> <rssi> <addr_type> <addr12hex> <props_hex> <phy1> <phy2> <data_hex>
 *     WD Z <t_us> <kanal> <rssi> <lqi> <psdu_hex ohne FCS>
 *     WD S kanal=<k> ble=<n> z=<n> verloren=<n>          (einmal pro Sekunde)
 *   Host → Gerät
 *     ?            Kennung erneut senden
 *     c <11..26>   802.15.4-Kanal fest
 *     h <ms>       802.15.4-Kanäle durchlaufen, <ms> pro Kanal (0 = aus)
 *     b <0|1>      BLE-Scan aus/ein
 *     z <0|1>      802.15.4 aus/ein
 */
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "freertos/queue.h"
#include "esp_timer.h"
#include "esp_chip_info.h"
#include "nvs_flash.h"
#include "driver/usb_serial_jtag.h"
#include "sdkconfig.h"
#include "soc/soc_caps.h"

#include "nimble/nimble_port.h"
#include "nimble/nimble_port_freertos.h"
#include "host/ble_hs.h"

#if SOC_IEEE802154_SUPPORTED
#include "esp_ieee802154.h"
#endif

#define FW_VERSION "0.1"
#define MAX_DATA 256

typedef enum { PKT_BLE, PKT_154 } pkt_kind_t;

typedef struct {
    pkt_kind_t kind;
    int64_t t_us;
    int8_t rssi;
    uint8_t a, b, c, d; /* BLE: addr_type, props, phy1, phy2 – 802.15.4: kanal, lqi */
    uint8_t addr[6];
    uint16_t len;
    uint8_t data[MAX_DATA];
} pkt_t;

static QueueHandle_t s_queue;
static volatile uint32_t s_n_ble, s_n_154, s_lost;
static volatile bool s_ble_on = true, s_154_on = true;
static volatile uint8_t s_channel = 15;
static volatile uint32_t s_hop_ms = 0;

/* ------------------------------------------------------------------ Ausgabe */

static void out(const char *s, size_t n)
{
    usb_serial_jtag_write_bytes(s, n, pdMS_TO_TICKS(50));
}

static void send_info(void)
{
    char line[128];
    const char *chip = CONFIG_IDF_TARGET;
    int n = snprintf(line, sizeof line, "WD I chip=%s fw=%s caps=ble%s\n", chip, FW_VERSION,
                     SOC_IEEE802154_SUPPORTED ? ",154" : "");
    out(line, n);
}

static char *hex(char *p, const uint8_t *d, size_t n)
{
    static const char h[] = "0123456789abcdef";
    for (size_t i = 0; i < n; i++) {
        *p++ = h[d[i] >> 4];
        *p++ = h[d[i] & 15];
    }
    return p;
}

static void writer_task(void *arg)
{
    static char line[96 + 2 * MAX_DATA];
    pkt_t p;
    for (;;) {
        if (xQueueReceive(s_queue, &p, portMAX_DELAY) != pdTRUE) {
            continue;
        }
        char *q = line;
        if (p.kind == PKT_BLE) {
            /* Adresse wie üblich mit dem höchstwertigen Byte zuerst */
            uint8_t a[6];
            for (int i = 0; i < 6; i++) {
                a[i] = p.addr[5 - i];
            }
            q += sprintf(q, "WD B %lld %d %u ", (long long)p.t_us, p.rssi, p.a);
            q = hex(q, a, 6);
            q += sprintf(q, " %02x %u %u ", p.b, p.c, p.d);
        } else {
            q += sprintf(q, "WD Z %lld %u %d %u ", (long long)p.t_us, p.a, p.rssi, p.b);
        }
        q = hex(q, p.data, p.len);
        *q++ = '\n';
        out(line, q - line);
    }
}

/* ------------------------------------------------------------------ BLE */

static void ble_scan_start(void);

static int gap_event(struct ble_gap_event *ev, void *arg)
{
    if (ev->type == BLE_GAP_EVENT_EXT_DISC) {
        const struct ble_gap_ext_disc_desc *d = &ev->ext_disc;
        /* unvollständige Teile erweiterter Pakete auslassen (Status ≠ vollständig) */
        if ((d->data_status & 3) != BLE_GAP_EXT_ADV_DATA_STATUS_COMPLETE) {
            return 0;
        }
        pkt_t p = {.kind = PKT_BLE, .t_us = esp_timer_get_time(), .rssi = d->rssi};
        p.a = d->addr.type;
        memcpy(p.addr, d->addr.val, 6);
        p.b = d->props;
        p.c = d->prim_phy;
        p.d = d->sec_phy;
        p.len = d->length_data; /* höchstens 255 ≤ MAX_DATA */
        memcpy(p.data, d->data, p.len);
        s_n_ble++;
        if (xQueueSend(s_queue, &p, 0) != pdTRUE) {
            s_lost++;
        }
    } else if (ev->type == BLE_GAP_EVENT_DISC_COMPLETE) {
        if (s_ble_on) {
            ble_scan_start();
        }
    }
    return 0;
}

static void ble_scan_start(void)
{
    /* passiv, Fenster = Intervall: der Empfänger hört dauernd zu (ausser 802.15.4 braucht ihn) */
    struct ble_gap_ext_disc_params uncoded = {.itvl = 0x60, .window = 0x60, .passive = 1};
    struct ble_gap_ext_disc_params coded = {.itvl = 0x60, .window = 0x30, .passive = 1};
    ble_gap_ext_disc(BLE_OWN_ADDR_PUBLIC, 0, 0, 0, 0, 0, &uncoded, &coded, gap_event, NULL);
}

static void ble_on_sync(void)
{
    if (s_ble_on) {
        ble_scan_start();
    }
}

static void ble_host_task(void *param)
{
    nimble_port_run();
    nimble_port_freertos_deinit();
}

/* ------------------------------------------------------------------ 802.15.4 */

#if SOC_IEEE802154_SUPPORTED
void IRAM_ATTR esp_ieee802154_receive_done(uint8_t *frame, esp_ieee802154_frame_info_t *info)
{
    /* frame[0] = Länge der PSDU einschliesslich 2 Byte FCS */
    uint8_t len = frame[0];
    if (len >= 3 && len <= 127) {
        pkt_t p = {.kind = PKT_154, .t_us = esp_timer_get_time(), .rssi = info->rssi};
        p.a = s_channel;
        p.b = info->lqi;
        p.len = len - 2;
        memcpy(p.data, frame + 1, p.len);
        s_n_154++;
        BaseType_t woken = pdFALSE;
        if (xQueueSendFromISR(s_queue, &p, &woken) != pdTRUE) {
            s_lost++;
        }
        portYIELD_FROM_ISR(woken);
    }
    esp_ieee802154_receive_handle_done(frame);
}

static void z_apply(void)
{
    if (s_154_on) {
        esp_ieee802154_set_channel(s_channel);
        esp_ieee802154_receive();
    } else {
        esp_ieee802154_sleep();
    }
}

static void z_init(void)
{
    esp_ieee802154_enable();
    esp_ieee802154_set_promiscuous(true);
    esp_ieee802154_set_rx_when_idle(true);
    z_apply();
}
#endif

/* ------------------------------------------------------------------ Befehle, Status */

static void handle_cmd(char *l)
{
    int v = atoi(l + 1);
    switch (l[0]) {
    case '?':
        send_info();
        break;
#if SOC_IEEE802154_SUPPORTED
    case 'c':
        if (v >= 11 && v <= 26) {
            s_hop_ms = 0;
            s_channel = v;
            z_apply();
        }
        break;
    case 'h':
        s_hop_ms = v < 0 ? 0 : v;
        break;
    case 'z':
        s_154_on = v != 0;
        z_apply();
        break;
#endif
    case 'b':
        if (v && !s_ble_on) {
            s_ble_on = true;
            ble_scan_start();
        } else if (!v && s_ble_on) {
            s_ble_on = false;
            ble_gap_disc_cancel();
        }
        break;
    }
}

static void control_task(void *arg)
{
    char line[32];
    size_t n = 0;
    int64_t next_status = esp_timer_get_time() + 1000000, next_hop = 0;
    for (;;) {
        uint8_t buf[32];
        int r = usb_serial_jtag_read_bytes(buf, sizeof buf, pdMS_TO_TICKS(10));
        for (int i = 0; i < r; i++) {
            if (buf[i] == '\n' || buf[i] == '\r') {
                if (n) {
                    line[n] = 0;
                    handle_cmd(line);
                    n = 0;
                }
            } else if (n < sizeof line - 1) {
                line[n++] = buf[i];
            }
        }
        int64_t now = esp_timer_get_time();
#if SOC_IEEE802154_SUPPORTED
        if (s_hop_ms && s_154_on && now >= next_hop) {
            s_channel = s_channel >= 26 ? 11 : s_channel + 1;
            z_apply();
            next_hop = now + (int64_t)s_hop_ms * 1000;
        }
#endif
        if (now >= next_status) {
            char s[96];
            int k = snprintf(s, sizeof s, "WD S kanal=%u ble=%lu z=%lu verloren=%lu\n", s_channel,
                             (unsigned long)s_n_ble, (unsigned long)s_n_154, (unsigned long)s_lost);
            out(s, k);
            next_status = now + 1000000;
        }
    }
}

void app_main(void)
{
    esp_err_t err = nvs_flash_init();
    if (err == ESP_ERR_NVS_NO_FREE_PAGES || err == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        nvs_flash_erase();
        nvs_flash_init();
    }
    usb_serial_jtag_driver_config_t ucfg = {.rx_buffer_size = 256, .tx_buffer_size = 4096};
    usb_serial_jtag_driver_install(&ucfg);

    s_queue = xQueueCreate(64, sizeof(pkt_t));
    xTaskCreate(writer_task, "wd_out", 4096, NULL, 5, NULL);

    nimble_port_init();
    ble_hs_cfg.sync_cb = ble_on_sync;
    nimble_port_freertos_init(ble_host_task);

#if SOC_IEEE802154_SUPPORTED
    z_init();
#endif
    send_info();
    xTaskCreate(control_task, "wd_ctl", 4096, NULL, 4, NULL);
}
