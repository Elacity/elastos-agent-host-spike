// Fixed local copy and closed stage definitions. Design source: 58aaafe6db48f8a3600f1e3bb8312499405502fc.
// Effects stay with the mounting window.
/* words: english */
import "./words.js";
const definitions = {
  "walletconnect": {
    "nothing-saved": {
      "notice": say.english("shared.connect_a_wallet_with_a_qr_code_then_sign_a"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      }
    },
    "internet-pending": {
      "status": say.english("shared.allow_walletconnect_to_use_the_internet"),
      "notice": say.english("shared.answer_in_inbox_to_get_your_qr_code"),
      "primary": {
        "id": "inbox",
        "label": say.english("shared.show_request"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "cancel",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "internet-refused": {
      "status": say.english("shared.internet_access_for_walletconnect_is_off"),
      "notice": say.english("shared.allow_internet_access_in_inbox_then_connect"),
      "primary": {
        "id": "inbox",
        "label": say.english("shared.open_inbox"),
        "quiet": false
      }
    },
    "internet-off": {
      "status": say.english("shared.internet_access_for_walletconnect_is_off"),
      "notice": say.english("shared.allow_internet_access_in_inbox_then_connect"),
      "primary": {
        "id": "inbox",
        "label": say.english("shared.open_inbox"),
        "quiet": false
      }
    },
    "internet-expired": {
      "status": say.english("shared.the_access_request_expired"),
      "notice": say.english("shared.review_the_request_in_inbox_then_connect_your"),
      "primary": {
        "id": "inbox",
        "label": say.english("shared.open_inbox"),
        "quiet": false
      },
      "focus": "inbox"
    },
    "internet-clearing": {
      "status": say.english("shared.internet_access_for_walletconnect_is_off"),
      "notice": say.english("shared.choose_finish_disconnecting_in_inbox_before"),
      "primary": {
        "id": "inbox",
        "label": say.english("shared.open_inbox"),
        "quiet": false
      }
    },
    "update-finishing": {"status": say.english("shared.walletconnect_continues_when_the_update")},
    "internet-ready": {
      "notice": say.english("shared.connect_a_wallet_with_a_qr_code_then_sign_a"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      }
    },
    "preparing-qr": {
      "status": say.english("shared.getting_your_qr_code"),
      "secondary": [
        {
          "id": "cancel",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "qr-shown": {
      "qr": true
    },
    "qr-cancelled": {
      "status": say.english("shared.connection_cancelled"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      },
      "focus": "connect"
    },
    "qr-expired": {
      "status": say.english("shared.qr_code_expired"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.try_again"),
        "quiet": false
      },
      "focus": "connect"
    },
    "connection-declined": {
      "status": say.english("shared.connection_declined"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.try_again"),
        "quiet": false
      },
      "focus": "connect"
    },
    "link-wait": {
      "status": say.english("shared.open_wallet_and_sign_the_message_to_confirm"),
      "notice": "",
      "selectedAccount": true,
      "wait": true,
      "dispatched": true,
      "secondary": [
        {
          "id": "stop-waiting",
          "label": say.english("shared.stop_waiting"),
          "quiet": false
        }
      ]
    },
    "link-declined": {
      "status": say.english("shared.your_wallet_declined_to_sign_the_message"),
      "notice": say.english("shared.send_another_message_to_confirm_this_account"),
      "selectedAccount": true,
      "primary": {
        "id": "finish",
        "label": say.english("shared.send_new_message"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "start-over",
          "label": say.english("shared.get_new_qr_code"),
          "quiet": true
        }
      ],
      "focus": "finish"
    },
    "link-timeout": {
      "status": say.english("shared.time_to_connect_ran_out"),
      "notice": say.english("shared.the_request_may_still_be_waiting_in_wallet"),
      "selectedAccount": true,
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "start-over",
          "label": say.english("shared.get_new_qr_code"),
          "quiet": true
        },
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "link-cancelled": {
      "status": say.english("shared.you_stopped_waiting"),
      "notice": say.english("shared.check_wallet_before_connecting_again_the"),
      "selectedAccount": true,
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "start-over",
          "label": say.english("shared.get_new_qr_code"),
          "quiet": true
        },
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "saved-unlinked": {
      "status": say.english("shared.confirm_this_account_is_yours"),
      "notice": say.english("shared.send_a_message_to_wallet_then_sign_it_there"),
      "selectedAccount": true,
      "primary": {
        "id": "finish",
        "label": say.english("shared.send_message"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "start-over",
          "label": say.english("shared.get_new_qr_code"),
          "quiet": true
        }
      ]
    },
    "connection-expired": {
      "status": say.english("shared.this_wallet_connection_expired"),
      "primary": {
        "id": "start-over",
        "label": say.english("shared.get_new_qr_code"),
        "quiet": false
      },
      "focus": "start-over"
    },
    "request-connection-expired": {
      "status": say.english("shared.this_wallet_connection_expired"),
      "notice": say.english("shared.reconnect_with_the_account_shown_on_this"),
      "account": true,
      "request": true,
      "wait": true,
      "primary": {
        "id": "start-over",
        "label": say.english("shared.get_new_qr_code"),
        "quiet": false
      },
      "focus": "start-over"
    },
    "wallet-removed": {
      "status": say.english("shared.your_wallet_removed_this_connection"),
      "notice": say.english("shared.scan_a_new_qr_code_to_reconnect"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      },
      "focus": "connect"
    },
    "linked": {
      "status": say.english("shared.connected"),
      "account": true,
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "focus": "close-window",
      "focusOutcome": true,
      "secondary": [
        {
          "id": "add-account",
          "label": say.english("shared.add_address"),
          "quiet": true
        }
      ]
    },
    "linked-multiple": {
      "status": say.english("shared.connected"),
      "account": true,
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "focus": "close-window",
      "focusOutcome": true,
      "secondary": [
        {
          "id": "add-account",
          "label": say.english("shared.add_address"),
          "quiet": true
        }
      ]
    },
    "request-waiting": {
      "account": true,
      "request": true,
      "wait": true,
      "requestAction": {
        "id": "send-request",
        "label": say.english("shared.continue_in_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "request-multiple": {
      "account": true,
      "request": true,
      "wait": true,
      "requestAction": {
        "id": "send-request",
        "label": say.english("shared.continue_in_wallet"),
        "quiet": false
      },
      "queueCount": 3,
      "choices": 0,
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "request-unsendable": {
      "status": say.english("shared.this_request_cannot_be_sent_from"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet",
        "label": say.english("shared.open_wallet"),
        "quiet": false
      },
      "focus": "open-wallet"
    },
    "request-expired": {
      "status": say.english("shared.this_request_expired"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "request-phone": {
      "status": say.english("shared.continue_in_wallet_2"),
      "notice": "",
      "account": true,
      "request": true,
      "wait": true,
      "dispatched": true,
      "secondary": [
        {
          "id": "stop-waiting",
          "label": say.english("shared.stop_waiting"),
          "quiet": false
        }
      ]
    },
    "request-declined": {
      "status": say.english("shared.wallet_declined_this_request"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "request-timeout": {
      "status": say.english("shared.time_to_answer_ran_out"),
      "notice": say.english("shared.the_request_may_still_be_waiting_in_wallet"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "request-done": {
      "status": say.english("shared.message_signed"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "request-cancelled": {
      "status": say.english("shared.the_request_may_still_be_in_progress_in"),
      "notice": say.english("shared.check_your_wallet_and_activity_in_wallet"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet",
        "label": say.english("shared.open_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "open-wallet"
    },
    "transaction-waiting": {
      "account": true,
      "request": true,
      "wait": true,
      "requestAction": {
        "id": "send-request",
        "label": say.english("shared.continue_in_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "transaction-deadline": {
      "status": say.english("shared.there_is_too_little_time_to_send_this"),
      "notice": say.english("shared.start_a_new_transaction_in_app"),
      "account": true,
      "request": true,
      "wait": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "transaction-phone": {
      "status": say.english("shared.the_transaction_may_still_be_waiting_in"),
      "notice": say.english("shared.home_disconnects_when_you_stop_waiting_check"),
      "account": true,
      "request": true,
      "wait": true,
      "dispatched": true,
      "secondary": [
        {
          "id": "stop-waiting",
          "label": say.english("shared.stop_waiting"),
          "quiet": false
        }
      ]
    },
    "transaction-declined": {
      "status": say.english("shared.wallet_did_not_approve_this_transaction"),
      "notice": say.english("shared.review_this_request_in_wallet"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet",
        "label": say.english("shared.open_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "open-wallet"
    },
    "transaction-timeout": {
      "status": say.english("shared.home_could_not_confirm_the_transaction_result"),
      "notice": say.english("shared.before_you_send_again_check_wallet_and"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet-activity",
        "label": say.english("shared.open_activity_in_wallet"),
        "quiet": false
      },
      "focus": "open-wallet-activity",
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "transaction-cancelled": {
      "status": say.english("shared.the_transaction_may_have_been_sent"),
      "notice": say.english("shared.check_wallet_and_activity_in_wallet_before"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet",
        "label": say.english("shared.open_wallet"),
        "quiet": false
      },
      "focus": "open-wallet",
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "transaction-wallet-error": {
      "status": say.english("shared.home_could_not_confirm_the_transaction_result"),
      "notice": say.english("shared.before_you_send_again_check_wallet_and"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet-activity",
        "label": say.english("shared.open_activity_in_wallet"),
        "quiet": false
      },
      "focus": "open-wallet-activity",
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "transaction-done": {
      "status": say.english("shared.transaction_sent"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet-activity",
        "label": say.english("shared.open_activity_in_wallet"),
        "quiet": false
      },
      "focus": "open-wallet-activity"
    },
    "transaction-reopened": {
      "status": say.english("shared.home_could_not_confirm_the_transaction_result"),
      "notice": say.english("shared.before_you_send_again_check_wallet_and"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet-activity",
        "label": say.english("shared.open_activity_in_wallet"),
        "quiet": false
      },
      "focus": "open-wallet-activity",
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "request-wallet-error": {
      "status": say.english("shared.wallet_could_not_sign_this_message"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "request-new-connection": {
      "status": say.english("shared.connect_on_network_to_send_this_request"),
      "notice": say.english("shared.choose_the_account_and_network_shown_on_this"),
      "account": true,
      "request": true,
      "wait": true,
      "primary": {
        "id": "start-over",
        "label": say.english("shared.get_new_qr_code"),
        "quiet": false
      }
    },
    "request-network-unsupported": {
      "status": say.english("shared.this_wallet_does_not_support_the_requested"),
      "notice": say.english("shared.use_a_wallet_that_supports_network_and_has"),
      "account": true,
      "request": true,
      "requiredAccount": true,
      "primary": {
        "id": "start-over",
        "label": say.english("shared.get_new_qr_code"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "open-wallet",
          "label": say.english("shared.open_wallet"),
          "quiet": true
        }
      ]
    },
    "request-wallet-removed": {
      "status": say.english("shared.wallet_ended_the_connection"),
      "notice": say.english("shared.this_request_has_not_been_sent_reconnect_then"),
      "account": true,
      "request": true,
      "primary": {
        "id": "start-over",
        "label": say.english("shared.get_new_qr_code"),
        "quiet": false
      },
      "focus": "start-over"
    },
    "request-sent-wallet-removed": {
      "status": say.english("shared.wallet_ended_the_connection_after_this"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "transaction-wallet-removed": {
      "status": say.english("shared.home_could_not_confirm_the_transaction_result"),
      "notice": say.english("shared.before_you_send_again_check_wallet_and"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet-activity",
        "label": say.english("shared.open_activity_in_wallet"),
        "quiet": false
      },
      "focus": "open-wallet-activity",
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "request-internet-off": {
      "status": say.english("shared.internet_access_for_walletconnect_is_off"),
      "notice": say.english("shared.allow_internet_access_in_inbox_to_continue"),
      "account": true,
      "request": true,
      "primary": {
        "id": "inbox",
        "label": say.english("shared.open_inbox"),
        "quiet": false
      }
    },
    "request-internet-pending": {
      "status": say.english("shared.allow_walletconnect_to_use_the_internet"),
      "notice": say.english("shared.allow_internet_access_in_inbox_to_continue"),
      "account": true,
      "request": true,
      "primary": {
        "id": "inbox",
        "label": say.english("shared.show_request"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "cancel",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "disconnecting": {
      "status": say.english("shared.disconnecting"),
      "account": true,
      "disconnect": false
    },
    "disconnected": {
      "status": say.english("shared.disconnected_your_accounts_remain_in_wallet"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      },
      "focus": "connect"
    },
    "window-expired": {
      "status": say.english("shared.this_window_is_no_longer_active"),
      "notice": say.english("shared.close_then_choose_walletconnect_in_wallet"),
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "focus": "close-window"
    },
    "guest-access": {
      "status": say.english("shared.you_cannot_turn_on_internet_access_for"),
      "notice": say.english("shared.ask_an_admin_of_this_home_to_open"),
      "primary": {
        "id": "check-status",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "focus": "check-status"
    },
    "link-error": {
      "status": say.english("shared.could_not_connect"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.try_again"),
        "quiet": false
      },
      "focus": "connect"
    },
    "request-list": {
      "account": true,
      "request": true,
      "wait": true,
      "requestPicker": true,
      "requestAction": {
        "id": "send-request",
        "label": say.english("shared.send_to_wallet"),
        "quiet": false
      },
      "reviewAction": {
        "id": "open-wallet",
        "label": say.english("shared.review_in_wallet"),
        "quiet": true
      },
      "focus": "select-request",
      "queueCount": 3,
      "choices": 3
    },
    "request-selected-second": {
      "account": true,
      "request": true,
      "wait": true,
      "requestAction": {
        "id": "send-request",
        "label": say.english("shared.send_to_wallet"),
        "quiet": false
      },
      "reviewAction": {
        "id": "open-wallet",
        "label": say.english("shared.review_in_wallet"),
        "quiet": true
      },
      "focus": "send-request",
      "queueCount": 3,
      "choices": 0
    },
    "request-next": {
      "status": say.english("shared.message_signed"),
      "account": true,
      "request": true,
      "outcome": true,
      "focusOutcome": true,
      "afterAnswer": true,
      "queueCount": 2,
      "choices": 1
    },
    "transaction-late-result": {
      "status": say.english("shared.transaction_sent_the_result_arrived_after"),
      "notice": say.english("shared.activity_in_wallet_has_the_transaction_result"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet-activity",
        "label": say.english("shared.open_activity_in_wallet"),
        "quiet": false
      },
      "focus": "open-wallet-activity"
    },
    "guest-ready": {
      "status": say.english("shared.internet_access_is_allowed"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      },
      "focus": "connect"
    },
    "link-busy": {
      "status": say.english("shared.wallet_has_not_answered"),
      "notice": say.english("shared.start_again_with_a_new_qr_code_this_ends_the"),
      "selectedAccount": true,
      "primary": {
        "id": "start-over",
        "label": say.english("shared.get_new_qr_code"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "check-access",
          "label": say.english("shared.check_again"),
          "quiet": true
        },
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "start-over"
    },
    "request-busy": {
      "status": say.english("shared.wallet_has_not_answered"),
      "notice": say.english("shared.close_the_request_may_still_be_waiting_in"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "check-access",
          "label": say.english("shared.check_again"),
          "quiet": true
        }
      ],
      "focus": "close-window"
    },
    "link-late-ignored": {
      "status": say.english("shared.the_signed_message_arrived_after_waiting"),
      "notice": say.english("shared.try_again_to_connect_with_a_new_qr_code"),
      "selectedAccount": true,
      "primary": {
        "id": "connect",
        "label": say.english("shared.try_again"),
        "quiet": false
      },
      "focus": "connect"
    },
    "focus": {
      "notice": say.english("shared.connect_a_wallet_with_a_qr_code_then_sign_a"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      },
      "focus": "connect"
    },
    "request-unavailable": {
      "status": say.english("shared.this_request_is_unavailable_here_to_try_again"),
      "request": true,
      "account": true,
      "focusOutcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      }
    },
    "wallet-loading": {
      "status": say.english("shared.loading_your_wallet_connections"),
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": true
      }
    },
    "wallet-unavailable": {
      "status": say.english("shared.home_could_not_load_your_wallet_connections"),
      "primary": {
        "id": "refresh-status",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "refresh-status"
    },
    "home-wallet-required": {
      "status": say.english("shared.create_or_import_an_account_in_wallet_to"),
      "primary": {
        "id": "open-wallet",
        "label": say.english("shared.open_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "provider-unavailable": {
      "status": say.english("shared.the_connection_to_your_wallet_is_unavailable"),
      "notice": say.english("shared.open_wallet_to_check_its_connection"),
      "primary": {
        "id": "refresh-status",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "account-changed": {
      "requiresSafeRetry": true,
      "status": say.english("shared.your_wallet_is_using_a_different_account"),
      "notice": say.english("shared.confirm_this_account_is_yours_before_you_use"),
      "primary": {
        "id": "send-message",
        "label": say.english("shared.send_message"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "start-over",
          "label": say.english("shared.get_new_qr_code"),
          "quiet": false
        },
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "account": true
    },
    "account-unavailable-unknown": {
      "requiresSafeRetry": true,
      "status": say.english("shared.your_wallet_is_not_showing_an_account"),
      "notice": say.english("shared.choose_an_account_in_your_wallet_then_return"),
      "primary": {
        "id": "start-over",
        "label": say.english("shared.get_new_qr_code"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "start-over"
    },
    "network-unsupported": {
      "status": say.english("shared.this_network_is_not_supported_here"),
      "notice": say.english("shared.choose_ethereum_elastos_smart_chain_base_or"),
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": true
      }
    },
    "preparing-request": {
      "status": say.english("shared.preparing_request"),
      "primary": {
        "id": "cancel",
        "label": say.english("shared.cancel"),
        "quiet": false
      }
    },
    "preparing-connection": {
      "status": say.english("shared.preparing_connection"),
      "primary": {
        "id": "cancel",
        "label": say.english("shared.cancel"),
        "quiet": false
      }
    },
    "add-account": {
      "status": say.english("shared.add_an_address"),
      "notice": say.english("shared.choose_another_account_in_wallet_then_get_a"),
      "account": true,
      "primary": {
        "id": "start-over",
        "label": say.english("shared.get_new_qr_code"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "back-to-connection",
          "label": say.english("shared.back_to_connection"),
          "quiet": true
        }
      ],
      "focus": "start-over"
    },
    "account-already-linked": {
      "status": say.english("shared.this_address_is_already_in_wallet"),
      "notice": say.english("shared.choose_another_account_in_wallet_then_get_a_2"),
      "account": true,
      "primary": {
        "id": "start-over",
        "label": say.english("shared.try_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "back-to-connection",
          "label": say.english("shared.back_to_connection"),
          "quiet": true
        }
      ],
      "focus": "start-over"
    },
    "add-qr-cancelled": {
      "status": say.english("shared.connection_cancelled"),
      "primary": {
        "id": "start-over",
        "label": say.english("shared.get_new_qr_code"),
        "quiet": false
      },
      "focus": "start-over",
      "secondary": [],
      "notice": say.english("shared.get_a_new_qr_code_to_connect_again_your")
    },
    "add-qr-expired": {
      "status": say.english("shared.qr_code_expired"),
      "primary": {
        "id": "start-over",
        "label": say.english("shared.get_new_qr_code"),
        "quiet": false
      },
      "focus": "start-over",
      "secondary": [],
      "notice": say.english("shared.get_a_new_qr_code_to_connect_again_your")
    },
    "add-connection-declined": {
      "status": say.english("shared.connection_declined"),
      "primary": {
        "id": "start-over",
        "label": say.english("shared.get_new_qr_code"),
        "quiet": false
      },
      "focus": "start-over",
      "secondary": [],
      "notice": say.english("shared.get_a_new_qr_code_to_connect_again_your")
    },
    "add-link-declined": {
      "status": say.english("shared.your_wallet_declined_to_sign_the_message"),
      "notice": say.english("shared.send_a_new_message_to_confirm_this_account_or"),
      "selectedAccount": true,
      "primary": {
        "id": "finish",
        "label": say.english("shared.send_new_message"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "start-over",
          "label": say.english("shared.get_new_qr_code"),
          "quiet": true
        }
      ],
      "focus": "finish"
    },
    "add-link-timeout": {
      "status": say.english("shared.time_to_connect_ran_out"),
      "notice": say.english("shared.the_message_may_still_be_waiting_in_wallet"),
      "selectedAccount": true,
      "primary": {
        "id": "start-over",
        "label": say.english("shared.get_new_qr_code"),
        "quiet": false
      },
      "secondary": [],
      "focus": "start-over"
    },
    "add-link-error": {
      "status": say.english("shared.could_not_connect"),
      "primary": {
        "id": "start-over",
        "label": say.english("shared.get_new_qr_code"),
        "quiet": false
      },
      "focus": "start-over",
      "secondary": [],
      "notice": say.english("shared.get_a_new_qr_code_to_connect_again_your")
    },
    "add-link-cancelled": {
      "status": say.english("shared.home_disconnected_from_wallet"),
      "notice": say.english("shared.the_message_may_still_be_waiting_there_get_a"),
      "selectedAccount": true,
      "primary": {
        "id": "start-over",
        "label": say.english("shared.get_new_qr_code"),
        "quiet": false
      },
      "secondary": [],
      "focus": "start-over"
    },
    "checking-response": {
      "status": say.english("shared.checking_your_wallet_answer"),
      "notice": "",
      "optionalRequest": true,
      "account": true,
      "dispatched": true,
      "primary": {
        "id": "stop-waiting",
        "label": say.english("shared.stop_waiting"),
        "quiet": true
      },
      "secondary": [],
      "focus": "stop-waiting"
    },
    "home-read-unavailable": {
      "status": say.english("shared.home_could_not_load_the_wallet_details"),
      "notice": say.english("shared.check_again_to_load_them"),
      "primary": {
        "id": "refresh-status",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "refresh-status"
    },
    "disconnect-error": {
      "status": say.english("shared.home_could_not_finish_disconnecting_this"),
      "notice": say.english("shared.try_disconnecting_again_closing_this_window"),
      "primary": {
        "id": "disconnect",
        "label": say.english("shared.disconnect"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "disconnect"
    },
    "request-rejected": {
      "status": say.english("shared.this_request_was_rejected"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "request": true,
      "account": true,
      "afterAnswer": true,
      "focusOutcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "request-dismissed": {
      "status": say.english("shared.this_request_was_dismissed"),
      "notice": say.english("shared.the_request_may_still_be_in_progress_in_2"),
      "request": true,
      "account": true,
      "afterAnswer": true,
      "focusOutcome": true,
      "primary": {
        "id": "open-wallet-activity",
        "label": say.english("shared.open_activity_in_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    }
  },
  "metamask": {
    "ready": {
      "notice": say.english("shared.choose_an_account_in_wallet_then_sign_the"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      }
    },
    "ready-multiple": {
      "notice": say.english("shared.connect_will_use_wallet_alternative_is_also"),
      "paymentSafeNotice": say.english("shared.connect_will_use_wallet"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      }
    },
    "extension-choose-wallet": {
      "status": say.english("shared.home_could_not_find_metamask_in_this_browser"),
      "notice": say.english("shared.choose_a_wallet"),
      "secondary": [
        {
          "id": "refresh-status",
          "label": say.english("shared.check_again"),
          "quiet": true
        },
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "walletPicker": true,
      "account": true,
      "focus": "select-wallet"
    },
    "extension-missing": {
      "status": say.english("shared.home_could_not_find_a_wallet_in_this_browser"),
      "notice": say.english("shared.open_home_in_a_browser_where_your_wallet_is"),
      "paymentSafeNotice": say.english("shared.open_home_in_a_browser_where_your_wallet_is"),
      "primary": {
        "id": "refresh-status",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "focus": "refresh-status",
      "account": true,
      "secondary": [
        {
          "id": "use-walletconnect",
          "label": say.english("shared.use_a_wallet_on_your_phone"),
          "quiet": false
        },
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "extensions-unavailable": {
      "status": say.english("shared.home_could_not_find_a_wallet_in_this_browser"),
      "notice": say.english("shared.open_home_in_a_browser_where_your_wallet_is"),
      "paymentSafeNotice": say.english("shared.open_home_in_a_browser_where_your_wallet_is"),
      "primary": {
        "id": "refresh-status",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "account": true,
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "refresh-status"
    },
    "extension-wait": {
      "status": say.english("shared.waiting_for_wallet"),
      "notice": "",
      "wait": true,
      "dispatched": true,
      "secondary": [
        {
          "id": "stop-waiting",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "extension-timeout": {
      "status": say.english("shared.time_to_connect_ran_out"),
      "notice": say.english("shared.the_request_may_still_be_waiting_in_wallet_2"),
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        },
        {
          "id": "use-walletconnect",
          "label": "WalletConnect",
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "extension-cancelled": {
      "status": say.english("shared.you_stopped_waiting"),
      "notice": say.english("shared.check_wallet_before_connecting_again_the"),
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        },
        {
          "id": "use-walletconnect",
          "label": "WalletConnect",
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "link-wait": {
      "status": say.english("shared.waiting_for_wallet"),
      "notice": "",
      "selectedAccount": true,
      "wait": true,
      "dispatched": true,
      "secondary": [
        {
          "id": "stop-waiting",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "connection-declined": {
      "status": say.english("shared.connection_declined"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.try_again"),
        "quiet": false
      },
      "focus": "connect"
    },
    "link-declined": {
      "status": say.english("shared.account_confirmation_declined"),
      "notice": say.english("shared.send_another_message_to_connect_this_account"),
      "selectedAccount": true,
      "primary": {
        "id": "send-message",
        "label": say.english("shared.send_new_message"),
        "quiet": false
      },
      "focus": "send-message"
    },
    "link-timeout": {
      "status": say.english("shared.time_to_connect_ran_out"),
      "notice": say.english("shared.the_request_may_still_be_waiting_in_wallet_2"),
      "selectedAccount": true,
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        },
        {
          "id": "use-walletconnect",
          "label": "WalletConnect",
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "link-cancelled": {
      "status": say.english("shared.you_stopped_waiting"),
      "notice": say.english("shared.check_wallet_before_connecting_again_the"),
      "selectedAccount": true,
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        },
        {
          "id": "use-walletconnect",
          "label": "WalletConnect",
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "link-late-ignored": {
      "status": say.english("shared.the_signed_message_arrived_after_waiting"),
      "notice": say.english("shared.try_again_to_confirm_this_account"),
      "selectedAccount": true,
      "primary": {
        "id": "connect",
        "label": say.english("shared.try_again"),
        "quiet": false
      },
      "focus": "connect"
    },
    "account-unavailable": {
      "status": say.english("shared.home_cannot_confirm_access_to_this_account_in"),
      "notice": say.english("shared.in_wallet_open_account_options_permissions"),
      "selectedAccount": true,
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "check-access",
          "label": say.english("shared.check_access"),
          "quiet": true
        }
      ],
      "focus": "connect"
    },
    "site-access-ended": {
      "status": say.english("shared.wallet_is_not_sharing_this_account_with_home"),
      "notice": say.english("shared.choose_connect_wallet_to_restore_access_in"),
      "selectedAccount": true,
      "primary": {
        "id": "restore-access",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      }
    },
    "connect-already-open": {
      "status": say.english("shared.a_connection_request_is_already_open_in"),
      "notice": say.english("shared.the_request_may_still_be_waiting_in_wallet_2"),
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        },
        {
          "id": "use-walletconnect",
          "label": "WalletConnect",
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "request-access-error": {
      "status": say.english("shared.wallet_did_not_allow_this_message"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "account": true,
      "request": true,
      "outcome": true,
      "requiredAccount": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "transaction-access-error": {
      "status": say.english("shared.wallet_did_not_allow_this_transaction"),
      "notice": say.english("shared.review_activity_in_wallet_before_starting_a"),
      "account": true,
      "request": true,
      "outcome": true,
      "requiredAccount": true,
      "primary": {
        "id": "open-wallet-activity",
        "label": say.english("shared.open_activity_in_wallet"),
        "quiet": false
      },
      "focus": "open-wallet-activity"
    },
    "request-network-declined": {
      "status": say.english("shared.home_could_not_confirm_the_requested_network"),
      "notice": say.english("shared.the_transaction_was_not_sent_try_again_to"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "send-request",
        "label": say.english("shared.try_again"),
        "quiet": false
      },
      "focus": "send-request"
    },
    "request-network-unknown": {
      "status": say.english("shared.wallet_does_not_know_the_requested_network"),
      "notice": say.english("shared.reject_this_request_in_wallet_or_ask_app_for"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet",
        "label": say.english("shared.open_wallet"),
        "quiet": false
      },
      "focus": "open-wallet"
    },
    "linked": {
      "status": say.english("shared.address_saved_in_wallet"),
      "account": true,
      "disconnect": false,
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "add-account",
          "label": say.english("shared.add_address"),
          "quiet": true
        }
      ],
      "focus": "close-window",
      "notice": say.english("shared.to_stop_sharing_remove_this_homes_connection")
    },
    "request-waiting": {
      "account": true,
      "request": true,
      "wait": true,
      "requestAction": {
        "id": "send-request",
        "label": say.english("shared.continue_in_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "request-multiple": {
      "account": true,
      "request": true,
      "wait": true,
      "requestAction": {
        "id": "send-request",
        "label": say.english("shared.continue_in_wallet"),
        "quiet": false
      },
      "queueCount": 3,
      "choices": 0,
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "request-unsendable": {
      "status": say.english("shared.home_cannot_confirm_access_to_the_account"),
      "notice": "",
      "account": true,
      "request": true,
      "outcome": true,
      "requiredAccount": true,
      "primary": {
        "id": "refresh-status",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "refresh-status"
    },
    "request-typed-data": {
      "account": true,
      "request": true,
      "wait": true,
      "requestAction": {
        "id": "send-request",
        "label": say.english("shared.continue_in_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "request-expired": {
      "status": say.english("shared.this_request_expired"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "request-extension": {
      "status": say.english("shared.waiting_for_wallet"),
      "notice": say.english("shared.open_wallet_from_your_browsers_extensions"),
      "account": true,
      "request": true,
      "wait": true,
      "dispatched": true,
      "secondary": [
        {
          "id": "stop-waiting",
          "label": say.english("shared.stop_waiting"),
          "quiet": false
        }
      ]
    },
    "request-declined": {
      "status": say.english("shared.wallet_declined_this_request"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "request-timeout": {
      "status": say.english("shared.time_to_answer_ran_out"),
      "notice": say.english("shared.the_request_may_still_be_waiting_in_wallet_2"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "request-done": {
      "status": say.english("shared.message_signed"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "request-cancelled": {
      "status": say.english("shared.the_request_may_still_be_in_progress_in"),
      "notice": say.english("shared.check_your_wallet_and_activity_in_wallet"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet",
        "label": say.english("shared.open_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "open-wallet"
    },
    "transaction-waiting": {
      "account": true,
      "request": true,
      "wait": true,
      "requestAction": {
        "id": "send-request",
        "label": say.english("shared.continue_in_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "transaction-extension": {
      "status": say.english("shared.waiting_for_wallet"),
      "notice": say.english("shared.check_wallet_your_wallet_may_still_send_the"),
      "account": true,
      "request": true,
      "wait": true,
      "dispatched": true,
      "secondary": [
        {
          "id": "stop-waiting",
          "label": say.english("shared.stop_waiting"),
          "quiet": false
        }
      ]
    },
    "transaction-declined": {
      "status": say.english("shared.wallet_did_not_approve_this_transaction"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "transaction-timeout": {
      "status": say.english("shared.home_does_not_know_if_the_transaction_was"),
      "notice": say.english("shared.before_you_send_again_check_wallet_then_open"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet-activity",
        "label": say.english("shared.open_activity_in_wallet"),
        "quiet": false
      },
      "focus": "open-wallet-activity",
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "transaction-cancelled": {
      "status": say.english("shared.the_transaction_may_have_been_sent"),
      "notice": say.english("shared.check_wallet_and_activity_in_wallet_before"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet",
        "label": say.english("shared.open_wallet"),
        "quiet": false
      },
      "focus": "open-wallet",
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "transaction-wallet-error": {
      "status": say.english("shared.home_does_not_know_if_the_transaction_was"),
      "notice": say.english("shared.before_you_send_again_check_wallet_then_open"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet-activity",
        "label": say.english("shared.open_activity_in_wallet"),
        "quiet": false
      },
      "focus": "open-wallet-activity",
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "transaction-done": {
      "status": say.english("shared.transaction_sent"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet-activity",
        "label": say.english("shared.open_activity_in_wallet"),
        "quiet": false
      },
      "focus": "open-wallet-activity"
    },
    "request-wallet-error": {
      "status": say.english("shared.wallet_could_not_sign_this_message"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "request-late-ignored": {
      "status": say.english("shared.the_signed_message_arrived_after_waiting"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "window-expired": {
      "status": say.english("shared.this_window_is_no_longer_active"),
      "notice": say.english("shared.close_then_open_wallet_from_home_and_choose"),
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "focus": "close-window"
    },
    "link-error": {
      "status": say.english("shared.home_could_not_confirm_the_connection"),
      "primary": {
        "id": "refresh-status",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "focus": "refresh-status",
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "request-list": {
      "account": true,
      "request": true,
      "wait": true,
      "requestPicker": true,
      "requestAction": {
        "id": "send-request",
        "label": say.english("shared.send_to_wallet"),
        "quiet": false
      },
      "reviewAction": {
        "id": "open-wallet",
        "label": say.english("shared.review_in_wallet"),
        "quiet": true
      },
      "focus": "select-request",
      "queueCount": 3,
      "choices": 3
    },
    "request-selected-second": {
      "account": true,
      "request": true,
      "wait": true,
      "requestAction": {
        "id": "send-request",
        "label": say.english("shared.send_to_wallet"),
        "quiet": false
      },
      "reviewAction": {
        "id": "open-wallet",
        "label": say.english("shared.review_in_wallet"),
        "quiet": true
      },
      "focus": "send-request",
      "queueCount": 3,
      "choices": 0
    },
    "request-next": {
      "status": say.english("shared.message_signed"),
      "account": true,
      "request": true,
      "outcome": true,
      "focusOutcome": true,
      "afterAnswer": true,
      "queueCount": 2,
      "choices": 1
    },
    "transaction-late-result": {
      "status": say.english("shared.transaction_sent_the_result_arrived_after"),
      "notice": say.english("shared.activity_in_wallet_has_the_transaction_result"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet-activity",
        "label": say.english("shared.open_activity_in_wallet"),
        "quiet": false
      },
      "focus": "open-wallet-activity"
    },
    "other-ethereum-wallet": {
      "status": say.english("shared.home_could_not_find_a_wallet_in_this_browser"),
      "notice": say.english("shared.open_home_in_a_browser_where_your_wallet_is"),
      "paymentSafeNotice": say.english("shared.open_home_in_a_browser_where_your_wallet_is"),
      "primary": {
        "id": "refresh-status",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "focus": "refresh-status",
      "account": true,
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "access-wrong-account": {
      "status": say.english("shared.wallet_returned_a_different_account"),
      "notice": say.english("shared.choose_connect_wallet_then_select_the"),
      "account": true,
      "request": true,
      "outcome": true,
      "requiredAccount": true,
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "check-access",
          "label": say.english("shared.check_access"),
          "quiet": true
        },
        {
          "id": "open-wallet",
          "label": say.english("shared.open_wallet"),
          "quiet": true
        }
      ],
      "focus": "connect"
    },
    "link-busy": {
      "status": say.english("shared.wallet_has_not_answered"),
      "notice": say.english("shared.close_the_request_may_still_be_waiting_in_2"),
      "selectedAccount": true,
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "check-access",
          "label": say.english("shared.check_again"),
          "quiet": true
        },
        {
          "id": "use-walletconnect",
          "label": "WalletConnect",
          "quiet": true
        }
      ],
      "focus": "close-window"
    },
    "request-busy": {
      "status": say.english("shared.wallet_has_not_answered"),
      "notice": say.english("shared.close_the_request_may_still_be_waiting_in_2"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "check-access",
          "label": say.english("shared.check_again"),
          "quiet": true
        }
      ],
      "focus": "close-window"
    },
    "extension-busy": {
      "status": say.english("shared.wallet_has_not_answered"),
      "notice": say.english("shared.close_the_request_may_still_be_waiting_in_2"),
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "check-access",
          "label": say.english("shared.check_again"),
          "quiet": true
        },
        {
          "id": "use-walletconnect",
          "label": "WalletConnect",
          "quiet": true
        }
      ],
      "focus": "close-window"
    },
    "extension-late-ignored": {
      "status": say.english("shared.wallet_answered_after_waiting_ended"),
      "notice": say.english("shared.try_again_to_connect"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.try_again"),
        "quiet": false
      },
      "focus": "connect"
    },
    "focus": {
      "notice": say.english("shared.choose_an_account_in_wallet_then_sign_the"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      },
      "focus": "connect"
    },
    "request-unavailable": {
      "status": say.english("shared.home_cannot_use_this_request_go_back_to_app"),
      "request": true,
      "account": true,
      "focusOutcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      }
    },
    "wallet-loading": {
      "status": say.english("shared.loading_your_wallet_connections"),
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": true
      }
    },
    "wallet-unavailable": {
      "status": say.english("shared.home_could_not_load_your_wallet_connections"),
      "primary": {
        "id": "refresh-status",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "refresh-status"
    },
    "home-wallet-required": {
      "status": say.english("shared.create_or_import_an_account_in_wallet_to"),
      "primary": {
        "id": "open-wallet",
        "label": say.english("shared.open_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "provider-unavailable": {
      "status": say.english("shared.the_connection_to_your_wallet_is_unavailable"),
      "notice": say.english("shared.open_wallet_to_check_its_connection"),
      "primary": {
        "id": "refresh-status",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "account-changed": {
      "requiresSafeRetry": true,
      "status": say.english("shared.your_wallet_is_using_a_different_account"),
      "notice": say.english("shared.confirm_this_account_is_yours_before_you_use"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "account": true
    },
    "account-unavailable-unknown": {
      "requiresSafeRetry": true,
      "status": say.english("shared.your_wallet_is_not_showing_an_account"),
      "notice": say.english("shared.open_wallet_and_choose_an_account_then"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "network-unsupported": {
      "status": say.english("shared.this_network_is_not_supported_here"),
      "notice": say.english("shared.choose_a_supported_network_in_wallet"),
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": true
      }
    },
    "preparing-request": {
      "status": say.english("shared.preparing_request"),
      "primary": {
        "id": "cancel",
        "label": say.english("shared.cancel"),
        "quiet": false
      }
    },
    "preparing-connection": {
      "status": say.english("shared.preparing_connection"),
      "primary": {
        "id": "cancel",
        "label": say.english("shared.cancel"),
        "quiet": false
      }
    },
    "request-rejected": {
      "status": say.english("shared.this_request_was_rejected"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "request": true,
      "account": true,
      "afterAnswer": true,
      "focusOutcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "request-dismissed": {
      "status": say.english("shared.this_request_was_dismissed"),
      "notice": say.english("shared.the_request_may_still_be_in_progress_in_2"),
      "request": true,
      "account": true,
      "afterAnswer": true,
      "focusOutcome": true,
      "primary": {
        "id": "open-wallet-activity",
        "label": say.english("shared.open_activity_in_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    }
  },
  "unisat": {
    "ready": {
      "notice": say.english("shared.choose_an_account_in_unisat_then_sign_a"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      }
    },
    "extension-missing": {
      "status": say.english("shared.home_could_not_find_unisat_in_this_browser"),
      "notice": say.english("shared.close_open_home_in_a_browser_where_unisat_is"),
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "focus": "close-window",
      "paymentSafeNotice": say.english("shared.close_open_home_in_a_browser_where_unisat_is")
    },
    "extensions-unavailable": {
      "status": say.english("shared.home_could_not_find_unisat_in_this_browser"),
      "notice": say.english("shared.close_open_home_in_a_browser_where_unisat_is"),
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "paymentSafeNotice": say.english("shared.close_open_home_in_a_browser_where_unisat_is")
    },
    "extension-wait": {
      "status": say.english("shared.waiting_for_wallet"),
      "notice": "",
      "wait": true,
      "dispatched": true,
      "secondary": [
        {
          "id": "stop-waiting",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "extension-timeout": {
      "status": say.english("shared.time_to_connect_ran_out"),
      "notice": say.english("shared.the_request_may_still_be_waiting_in_wallet_2"),
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "extension-cancelled": {
      "status": say.english("shared.you_stopped_waiting"),
      "notice": say.english("shared.check_wallet_before_connecting_again_the"),
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "link-wait": {
      "status": say.english("shared.waiting_for_wallet"),
      "notice": "",
      "selectedAccount": true,
      "wait": true,
      "dispatched": true,
      "secondary": [
        {
          "id": "stop-waiting",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "connection-declined": {
      "status": say.english("shared.connection_declined"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.try_again"),
        "quiet": false
      },
      "focus": "connect"
    },
    "link-declined": {
      "status": say.english("shared.account_confirmation_declined"),
      "notice": say.english("shared.send_another_message_to_connect_this_account"),
      "selectedAccount": true,
      "primary": {
        "id": "send-message",
        "label": say.english("shared.send_new_message"),
        "quiet": false
      },
      "focus": "send-message"
    },
    "link-timeout": {
      "status": say.english("shared.time_to_connect_ran_out"),
      "notice": say.english("shared.the_request_may_still_be_waiting_in_wallet_2"),
      "selectedAccount": true,
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "link-cancelled": {
      "status": say.english("shared.you_stopped_waiting"),
      "notice": say.english("shared.check_wallet_before_connecting_again_the"),
      "selectedAccount": true,
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "link-late-ignored": {
      "status": say.english("shared.the_signed_message_arrived_after_waiting"),
      "notice": say.english("shared.try_again_to_confirm_this_account"),
      "selectedAccount": true,
      "primary": {
        "id": "connect",
        "label": say.english("shared.try_again"),
        "quiet": false
      },
      "focus": "connect"
    },
    "account-unavailable": {
      "status": say.english("shared.home_cannot_use_this_unisat_account_right_now"),
      "notice": say.english("shared.choose_the_required_account_in_wallet_then"),
      "selectedAccount": true,
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "check-access",
          "label": say.english("shared.check_access"),
          "quiet": true
        }
      ],
      "focus": "connect"
    },
    "network-changed": {
      "status": say.english("shared.wallet_is_using_a_bitcoin_test_network"),
      "notice": say.english("shared.select_bitcoin_mainnet_in_wallet_then_try"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.try_again"),
        "quiet": false
      }
    },
    "network-fractal": {
      "status": say.english("shared.home_supports_bitcoin_mainnet_only"),
      "notice": say.english("shared.select_bitcoin_mainnet_in_wallet_then_try"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.try_again"),
        "quiet": false
      }
    },
    "network-unknown": {
      "status": say.english("shared.home_cannot_identify_this_wallet_network"),
      "notice": say.english("shared.select_bitcoin_mainnet_in_wallet_then_try"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.try_again"),
        "quiet": false
      }
    },
    "linked": {
      "status": say.english("shared.connected"),
      "account": true,
      "disconnect": false,
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "focus": "close-window",
      "secondary": [
        {
          "id": "add-account",
          "label": say.english("shared.add_address"),
          "quiet": true
        }
      ]
    },
    "request-waiting": {
      "account": true,
      "request": true,
      "wait": true,
      "requestAction": {
        "id": "send-request",
        "label": say.english("shared.continue_in_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "request-multiple": {
      "account": true,
      "request": true,
      "wait": true,
      "requestAction": {
        "id": "send-request",
        "label": say.english("shared.continue_in_wallet"),
        "quiet": false
      },
      "queueCount": 3,
      "choices": 0,
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.cancel"),
          "quiet": true
        }
      ]
    },
    "request-unsendable": {
      "status": say.english("shared.home_cannot_use_the_unisat_account_this"),
      "notice": say.english("shared.choose_the_required_account_in_wallet_then"),
      "account": true,
      "request": true,
      "outcome": true,
      "requiredAccount": true,
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "check-access",
          "label": say.english("shared.check_access"),
          "quiet": true
        },
        {
          "id": "open-wallet",
          "label": say.english("shared.open_wallet"),
          "quiet": true
        }
      ],
      "focus": "connect"
    },
    "request-expired": {
      "status": say.english("shared.this_request_expired"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "request-extension": {
      "status": say.english("shared.waiting_for_wallet"),
      "notice": say.english("shared.open_unisat_from_your_browsers_extensions"),
      "account": true,
      "request": true,
      "wait": true,
      "dispatched": true,
      "secondary": [
        {
          "id": "stop-waiting",
          "label": say.english("shared.stop_waiting"),
          "quiet": false
        }
      ]
    },
    "request-declined": {
      "status": say.english("shared.wallet_declined_this_request"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "request-timeout": {
      "status": say.english("shared.time_to_answer_ran_out"),
      "notice": say.english("shared.the_request_may_still_be_waiting_in_wallet_2"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "request-done": {
      "status": say.english("shared.message_signed"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "request-cancelled": {
      "status": say.english("shared.the_request_may_still_be_in_progress_in"),
      "notice": say.english("shared.check_your_wallet_and_activity_in_wallet"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-wallet",
        "label": say.english("shared.open_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "open-wallet"
    },
    "request-wallet-error": {
      "status": say.english("shared.wallet_could_not_sign_this_message"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "request-late-ignored": {
      "status": say.english("shared.the_signed_message_arrived_after_waiting"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "focus": "open-request-app"
    },
    "window-expired": {
      "status": say.english("shared.this_window_is_no_longer_active"),
      "notice": say.english("shared.close_then_choose_wallet_in_wallet"),
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "focus": "close-window"
    },
    "wallet-locked": {
      "status": say.english("shared.unisat_is_locked"),
      "notice": say.english("shared.unlock_unisat_then_select_try_again"),
      "primary": {"id":"connect","label":say.english("shared.try_again"),"quiet":false},
      "secondary": [{"id":"close-window","label":say.english("shared.cancel"),"quiet":true}],
      "focus":"connect"
    },
    "link-error": {
      "status": say.english("shared.could_not_connect"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.try_again"),
        "quiet": false
      },
      "focus": "connect"
    },
    "request-list": {
      "account": true,
      "request": true,
      "wait": true,
      "requestPicker": true,
      "requestAction": {
        "id": "send-request",
        "label": say.english("shared.send_to_wallet"),
        "quiet": false
      },
      "reviewAction": {
        "id": "open-wallet",
        "label": say.english("shared.review_in_wallet"),
        "quiet": true
      },
      "focus": "select-request",
      "queueCount": 3,
      "choices": 3
    },
    "request-selected-second": {
      "account": true,
      "request": true,
      "wait": true,
      "requestAction": {
        "id": "send-request",
        "label": say.english("shared.send_to_wallet"),
        "quiet": false
      },
      "reviewAction": {
        "id": "open-wallet",
        "label": say.english("shared.review_in_wallet"),
        "quiet": true
      },
      "focus": "send-request",
      "queueCount": 3,
      "choices": 0
    },
    "request-next": {
      "status": say.english("shared.message_signed"),
      "account": true,
      "request": true,
      "outcome": true,
      "focusOutcome": true,
      "afterAnswer": true,
      "queueCount": 2,
      "choices": 1
    },
    "request-network-testnet": {
      "status": say.english("shared.wallet_is_using_a_bitcoin_test_network"),
      "notice": say.english("shared.select_bitcoin_mainnet_in_wallet_then_check"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_network"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "open-wallet",
          "label": say.english("shared.open_wallet"),
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "request-network-fractal": {
      "status": say.english("shared.home_supports_bitcoin_mainnet_only"),
      "notice": say.english("shared.select_bitcoin_mainnet_in_wallet_then_check"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_network"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "open-wallet",
          "label": say.english("shared.open_wallet"),
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "request-network-unknown": {
      "status": say.english("shared.home_cannot_identify_this_wallet_network"),
      "notice": say.english("shared.select_bitcoin_mainnet_in_wallet_then_check"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "check-access",
        "label": say.english("shared.check_network"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "open-wallet",
          "label": say.english("shared.open_wallet"),
          "quiet": true
        }
      ],
      "focus": "check-access"
    },
    "link-busy": {
      "status": say.english("shared.wallet_has_not_answered"),
      "notice": say.english("shared.close_the_request_may_still_be_waiting_in_2"),
      "selectedAccount": true,
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "check-access",
          "label": say.english("shared.check_again"),
          "quiet": true
        }
      ],
      "focus": "close-window"
    },
    "request-busy": {
      "status": say.english("shared.wallet_has_not_answered"),
      "notice": say.english("shared.close_the_request_may_still_be_waiting_in_2"),
      "account": true,
      "request": true,
      "outcome": true,
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "check-access",
          "label": say.english("shared.check_again"),
          "quiet": true
        }
      ],
      "focus": "close-window"
    },
    "extension-busy": {
      "status": say.english("shared.wallet_has_not_answered"),
      "notice": say.english("shared.close_the_request_may_still_be_waiting_in_2"),
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "check-access",
          "label": say.english("shared.check_again"),
          "quiet": true
        }
      ],
      "focus": "close-window"
    },
    "extension-late-ignored": {
      "status": say.english("shared.wallet_answered_after_waiting_ended"),
      "notice": say.english("shared.try_again_to_connect"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.try_again"),
        "quiet": false
      },
      "focus": "connect"
    },
    "focus": {
      "notice": say.english("shared.choose_an_account_in_unisat_then_sign_a"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect_wallet"),
        "quiet": false
      },
      "focus": "connect"
    },
    "request-unavailable": {
      "status": say.english("shared.this_request_is_unavailable_go_back_to_the"),
      "request": true,
      "account": true,
      "focusOutcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      }
    },
    "wallet-loading": {
      "status": say.english("shared.loading_your_wallet_connections"),
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": true
      }
    },
    "wallet-unavailable": {
      "status": say.english("shared.home_could_not_load_your_wallet_connections"),
      "primary": {
        "id": "refresh-status",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "focus": "refresh-status"
    },
    "home-wallet-required": {
      "status": say.english("shared.create_or_import_an_account_in_wallet_to"),
      "primary": {
        "id": "open-wallet",
        "label": say.english("shared.open_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "provider-unavailable": {
      "status": say.english("shared.the_connection_to_your_wallet_is_unavailable"),
      "notice": say.english("shared.open_wallet_to_check_its_connection"),
      "primary": {
        "id": "refresh-status",
        "label": say.english("shared.check_again"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "account-changed": {
      "requiresSafeRetry": true,
      "status": say.english("shared.your_wallet_is_using_a_different_account"),
      "notice": say.english("shared.confirm_this_account_is_yours_before_you_use"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ],
      "account": true
    },
    "account-unavailable-unknown": {
      "requiresSafeRetry": true,
      "status": say.english("shared.your_wallet_is_not_showing_an_account"),
      "notice": say.english("shared.open_wallet_and_choose_an_account_then"),
      "primary": {
        "id": "connect",
        "label": say.english("shared.connect"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "network-unsupported": {
      "status": say.english("shared.this_network_is_not_supported_here"),
      "notice": say.english("shared.choose_a_supported_network_in_wallet"),
      "primary": {
        "id": "close-window",
        "label": say.english("shared.close_window"),
        "quiet": true
      }
    },
    "preparing-request": {
      "status": say.english("shared.preparing_request"),
      "primary": {
        "id": "cancel",
        "label": say.english("shared.cancel"),
        "quiet": false
      }
    },
    "preparing-connection": {
      "status": say.english("shared.preparing_connection"),
      "primary": {
        "id": "cancel",
        "label": say.english("shared.cancel"),
        "quiet": false
      }
    },
    "request-rejected": {
      "status": say.english("shared.this_request_was_rejected"),
      "notice": say.english("shared.to_try_again_go_back_to_app_and_start_a_new"),
      "request": true,
      "account": true,
      "afterAnswer": true,
      "focusOutcome": true,
      "primary": {
        "id": "open-request-app",
        "label": say.english("shared.open_app"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    },
    "request-dismissed": {
      "status": say.english("shared.this_request_was_dismissed"),
      "notice": say.english("shared.a_request_may_still_be_waiting_in_unisat"),
      "request": true,
      "account": true,
      "afterAnswer": true,
      "focusOutcome": true,
      "primary": {
        "id": "open-wallet-activity",
        "label": say.english("shared.open_activity_in_wallet"),
        "quiet": false
      },
      "secondary": [
        {
          "id": "close-window",
          "label": say.english("shared.close_window"),
          "quiet": true
        }
      ]
    }
  },
  "panel": {
    "empty": {},
    "empty-alt": {},
    "linked": {
      "account": true
    },
    "linked-unisat": {
      "account": true
    },
    "unconfigured": {
      "walletconnectAvailable": false
    },
    "linked-metamask": {
      "account": true
    },
    "linked-unnamed": {
      "account": true
    },
    "empty-return": {
      "returnFocus": true
    },
    "linked-return": {
      "account": true,
      "returnFocus": true
    },
    "linked-metamask-return": {
      "account": true,
      "returnFocus": true
    },
    "linked-unisat-return": {
      "account": true,
      "returnFocus": true
    }
  }
};
const freeze = value => { if(value && typeof value==='object'){Object.values(value).forEach(freeze);Object.freeze(value);}return value;};
export const screens = freeze(definitions);
