// The module's log lines (hilog, domain 0x5151, tag "Queqiao"): `hdc hilog | grep Queqiao` shows them.
#pragma once

#undef LOG_DOMAIN
#undef LOG_TAG
#define LOG_DOMAIN 0x5151
#define LOG_TAG "Queqiao"
#include <hilog/log.h>

#define QLOGI(...) OH_LOG_Print(LOG_APP, LOG_INFO, LOG_DOMAIN, LOG_TAG, __VA_ARGS__)
#define QLOGW(...) OH_LOG_Print(LOG_APP, LOG_WARN, LOG_DOMAIN, LOG_TAG, __VA_ARGS__)
